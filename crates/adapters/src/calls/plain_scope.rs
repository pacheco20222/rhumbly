//! Proves, within one file, which function a call without a receiver names.
//!
//! A pre-pass records every name that the file binds with the byte range where the binding is
//! visible. A call then resolves at the innermost range that binds its name. Whatever is not
//! proven stays unrecorded, and queries keep the name matches.

mod bindings;
mod exports;
mod go;
mod php;
mod python;
mod rust;
pub(crate) mod scan;
mod script;

use crate::import_names::ImportBinding;
use bindings::{Binding, BindingKind, Bindings, key, length};
use rhumbly_core::{Language, PlainScope};
use scan::{Allowance, Range, contains, innermost, range_of};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tree_sitter::Node;

pub(crate) use python::dotted_attribute_name;

/// Name bindings of one file and the allowance left to resolve its calls.
pub(crate) struct PlainScopes {
    bindings: Bindings,
    allowance: Allowance,
    /// The scan covered the whole file and the allowance lasts.
    complete: bool,
}

impl PlainScopes {
    pub(crate) fn new(
        language: Language,
        root: Node<'_>,
        source: &[u8],
        import_nodes: HashMap<Range, ImportBinding>,
        started: Instant,
        timeout: Duration,
    ) -> Self {
        let mut bindings = Bindings::new(language, range_of(root), import_nodes);
        let mut allowance = Allowance::new(started, timeout);
        let collect = match language {
            Language::Rust => rust::collect,
            Language::TypeScript | Language::JavaScript => script::collect,
            Language::Python => python::collect,
            Language::Go => go::collect,
            Language::Php => php::collect,
            // The members of the enclosing types resolve a plain C# call.
            Language::CSharp => |_: Node<'_>, _: &[u8], _: &mut Allowance, _: &mut Bindings| None,
        };
        let complete = collect(root, source, &mut allowance, &mut bindings)
            .and_then(|()| bindings.record_errors(root, &mut allowance))
            .is_some();
        Self {
            bindings,
            allowance,
            complete,
        }
    }

    /// What a plain call of `name` at a position in the file is proven to reach.
    pub(crate) fn resolve(&mut self, position: usize, name: &str) -> Option<PlainScope> {
        if !self.complete {
            return None;
        }
        let key = key(self.bindings.language, name);
        if self.bindings.rebound.contains(key.as_ref()) {
            return None;
        }
        match self.bindings.functions.get(key.as_ref()) {
            Some(1) => {}
            None if self.bindings.package_names => {}
            _ => return None,
        }
        let resolved = self.lookup(position, &key);
        // A partial comparison proves nothing, and neither do later ones.
        self.complete = resolved.is_some();
        resolved?
    }

    /// None when the allowance ran out.
    fn lookup(&mut self, position: usize, key: &str) -> Option<Option<PlainScope>> {
        let (names, allowance) = (&self.bindings, &mut self.allowance);
        if innermost(&names.errors, |range| *range, position, allowance)?.is_some() {
            return Some(None);
        }
        let entries = names.names.get(key).map_or(&[][..], Vec::as_slice);
        let module = innermost(&names.modules, |module| module.body, position, allowance)?;
        // Only a name bound in a class body needs the comparison with every earlier scope.
        let python_scope = if entries.iter().any(|binding| binding.in_class) {
            innermost(&names.python_scopes, |range| *range, position, allowance)?
        } else {
            None
        };
        let visible = |binding: &Binding| {
            contains(binding.scope, position)
                && module.is_none_or(|module| module.sees(binding.scope))
                && (!binding.in_class || python_scope == Some(&binding.scope))
        };
        let binding = match nearest(entries, visible, allowance)? {
            Nearest::Unbound => {
                let package = names.package_names && !go::is_builtin(key);
                return Some(package.then_some(PlainScope::Package));
            }
            Nearest::Several => return Some(None),
            Nearest::One(binding) => binding,
        };
        let BindingKind::Function(definition) = binding.kind else {
            return Some(None);
        };
        if !clear_of_open_and_star(names, binding.scope, definition, position, allowance)? {
            return Some(None);
        }
        Some(Some(PlainScope::File))
    }

    /// Ordinal of the import row proven for `name` (or dotted Python import `a.b`) at `position`.
    pub(crate) fn resolve_import(&mut self, position: usize, name: &str) -> Option<u32> {
        if !self.complete
            || self.bindings.has_dot_import
            || !self.bindings.import_names.contains(name)
        {
            return None;
        }
        if self.bindings.rebound.contains(name) {
            return None;
        }
        if let Some((head, _)) = name.split_once('.')
            && self.bindings.rebound.contains(head)
        {
            return None;
        }
        let resolved = self.lookup_import(position, name);
        self.complete = resolved.is_some();
        resolved?
    }

    /// None when the allowance ran out.
    fn lookup_import(&mut self, position: usize, name: &str) -> Option<Option<u32>> {
        let (names, allowance) = (&self.bindings, &mut self.allowance);
        if innermost(&names.errors, |range| *range, position, allowance)?.is_some() {
            return Some(None);
        }
        let entries = names.names.get(name).map_or(&[][..], Vec::as_slice);
        let python_scope = if entries.iter().any(|binding| binding.in_class) {
            innermost(&names.python_scopes, |range| *range, position, allowance)?
        } else {
            None
        };
        let visible = |binding: &Binding| {
            contains(binding.scope, position)
                && (!binding.in_class || python_scope == Some(&binding.scope))
        };
        let Nearest::One(binding) = nearest(entries, visible, allowance)? else {
            return Some(None);
        };
        let BindingKind::Import { ordinal, start } = binding.kind else {
            return Some(None);
        };
        if !clear_of_open_and_star(names, binding.scope, start, position, allowance)? {
            return Some(None);
        }
        if let Some((head, _)) = name.split_once('.')
            && !dotted_root_unshadowed(names, head, binding.scope, position, allowance)?
        {
            return Some(None);
        }
        Some(Some(ordinal))
    }
}

fn clear_of_open_and_star(
    names: &Bindings,
    scope: Range,
    start: usize,
    position: usize,
    allowance: &mut Allowance,
) -> Option<bool> {
    for &open in &names.open_scopes {
        allowance.charge()?;
        if contains(open, position) && length(open) < length(scope) {
            return Some(false);
        }
    }
    for &(star_scope, import) in &names.star_imports {
        allowance.charge()?;
        if star_scope == scope && import > start {
            return Some(false);
        }
    }
    Some(true)
}

fn dotted_root_unshadowed(
    names: &Bindings,
    head: &str,
    import_scope: Range,
    position: usize,
    allowance: &mut Allowance,
) -> Option<bool> {
    let entries = names.names.get(head).map_or(&[][..], Vec::as_slice);
    let python_scope = if entries.iter().any(|binding| binding.in_class) {
        innermost(&names.python_scopes, |range| *range, position, allowance)?
    } else {
        None
    };
    let import_len = length(import_scope);
    for entry in entries {
        allowance.charge()?;
        if !contains(entry.scope, position)
            || (entry.in_class && python_scope != Some(&entry.scope))
        {
            continue;
        }
        let len = length(entry.scope);
        if len < import_len
            || (entry.scope == import_scope && entry.kind != BindingKind::DottedImportRoot)
        {
            return Some(false);
        }
    }
    Some(true)
}

enum Nearest {
    Unbound,
    One(Binding),
    /// The innermost scope binds the name more than once.
    Several,
}

fn nearest(
    entries: &[Binding],
    visible: impl Fn(&Binding) -> bool,
    allowance: &mut Allowance,
) -> Option<Nearest> {
    let mut nearest = Nearest::Unbound;
    let mut size = usize::MAX;
    for binding in entries {
        allowance.charge()?;
        if !visible(binding) || length(binding.scope) > size {
            continue;
        }
        nearest = if length(binding.scope) < size {
            Nearest::One(*binding)
        } else {
            Nearest::Several
        };
        size = length(binding.scope);
    }
    Some(nearest)
}

/// Whether the call names a function: not `new Name()`, a macro or a path such as `::name()`.
pub(crate) fn is_plain_call(language: Language, call: Node<'_>, name: Node<'_>) -> bool {
    let callee = call.child_by_field_name("function");
    match language {
        Language::Rust => callee.is_some_and(|callee| {
            callee == name || callee.child_by_field_name("function") == Some(name)
        }),
        Language::Php => call.kind() == "function_call_expression" && callee == Some(name),
        Language::TypeScript | Language::JavaScript => {
            call.kind() == "call_expression" || super::is_jsx_element(call)
        }
        Language::Python | Language::Go => true,
        Language::CSharp => false,
    }
}
