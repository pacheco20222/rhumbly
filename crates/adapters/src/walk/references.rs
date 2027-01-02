use super::{MAX_RETAINED_BYTES, Owner, Walker};
use crate::{calls, names};
use rhumbly_core::{
    ByteRange, ExtractedReference, ExtractionStatus, Language, MAX_REFERENCES, ReceiverKind,
    ReferenceKind, SymbolKind,
};
use std::mem::size_of;
use tree_sitter::Node;

impl Walker<'_> {
    pub(super) fn visit_call(&mut self, node: Node<'_>, owner: Owner) {
        if self.language == Language::CSharp && node.kind() == "argument" {
            self.visit_method_value(node, owner);
            return;
        }
        let Some(site) = calls::site(self.language, node, self.source) else {
            return;
        };
        let reference = match site {
            calls::Site::Dynamic => {
                self.extraction.dynamic_calls = self.extraction.dynamic_calls.saturating_add(1);
                return;
            }
            calls::Site::Unsupported => {
                self.extraction.unsupported_calls =
                    self.extraction.unsupported_calls.saturating_add(1);
                return;
            }
            calls::Site::Invalid => None,
            calls::Site::Named(name, receiver) => self.reference(
                node,
                name,
                receiver,
                owner,
                if node.kind() == "macro_invocation" {
                    ReferenceKind::MacroCall
                } else {
                    ReferenceKind::Call
                },
            ),
        };
        if let Some(reference) = reference {
            self.emit_reference(reference);
        } else {
            self.note_skipped_reference();
        }
    }

    /// An argument that names no method is not a call the walk failed to read, so it is not
    /// counted as skipped.
    fn visit_method_value(&mut self, argument: Node<'_>, owner: Owner) {
        let Some(site) = calls::method_values::site(argument, self.source) else {
            return;
        };
        let Some(enclosing) = names::range(site.0).and_then(|range| self.call_owner(range, owner))
        else {
            return;
        };
        let reference = calls::method_values::reference(
            self.source,
            site,
            enclosing,
            &mut self.receiver_types,
            &mut self.declared_methods,
        );
        if let Some(reference) = reference {
            if self.reference_cap_reached() {
                self.note_skipped_reference();
            } else {
                self.emit_reference(reference);
            }
        }
    }

    fn reference(
        &mut self,
        node: Node<'_>,
        name: Node<'_>,
        receiver: Option<Node<'_>>,
        owner: Owner,
        kind: ReferenceKind,
    ) -> Option<ExtractedReference> {
        if self.reference_cap_reached() {
            return None;
        }
        let enclosing = self.call_owner(names::range(node)?, owner)?;
        let mut reference = calls::reference(
            self.source,
            node,
            (name, receiver),
            enclosing,
            &mut self.receiver_types,
            kind,
            true,
        )?;
        self.resolve_plain_call(node, name, node.start_byte(), &mut reference);
        self.resolve_import_call(node, receiver, node.start_byte(), &mut reference);
        Some(reference)
    }

    /// Records what the scopes at `position` in the file prove about a call without a receiver.
    pub(super) fn resolve_plain_call(
        &mut self,
        call: Node<'_>,
        name: Node<'_>,
        position: usize,
        reference: &mut ExtractedReference,
    ) {
        if reference.kind == ReferenceKind::Call
            && reference.receiver == ReceiverKind::None
            && calls::plain_scope::is_plain_call(self.language, call, name)
        {
            reference.plain_scope = self.plain_scopes.resolve(position, &reference.name);
        }
    }

    /// Records the `import_name` row proven for a call's callee (`f()`) or receiver (`u.f()`).
    fn resolve_import_call(
        &mut self,
        call: Node<'_>,
        receiver: Option<Node<'_>>,
        position: usize,
        reference: &mut ExtractedReference,
    ) {
        if reference.kind != ReferenceKind::Call || reference.plain_scope.is_some() {
            return;
        }
        if self.language == Language::Go {
            self.resolve_go_import_call(call, receiver, position, reference);
            return;
        }
        if !matches!(
            self.language,
            Language::TypeScript | Language::JavaScript | Language::Python | Language::Rust
        ) || self.language == Language::Rust && reference.receiver != ReceiverKind::None
        {
            return;
        }
        if !is_regular_call(self.language, call) || is_decorator_call(call) {
            return;
        }
        reference.import_ordinal = match (reference.receiver, receiver) {
            (ReceiverKind::None, None) => {
                self.plain_scopes.resolve_import(position, &reference.name)
            }
            (ReceiverKind::Expression, Some(receiver)) => {
                let target = import_receiver_name(self.language, receiver, self.source);
                target.and_then(|name| self.plain_scopes.resolve_import(position, &name))
            }
            _ => None,
        };
    }

    fn resolve_go_import_call(
        &mut self,
        call: Node<'_>,
        receiver: Option<Node<'_>>,
        position: usize,
        reference: &mut ExtractedReference,
    ) {
        if call.kind() != "call_expression"
            || reference.receiver != ReceiverKind::Expression
            || reference.receiver_type.is_some()
        {
            return;
        }
        let Some(receiver) = receiver else {
            return;
        };
        if let Some((pkg, ty, pos)) = self
            .receiver_types
            .infer_go_qualified(self.source, receiver)
        {
            if let Some(ordinal) = self.plain_scopes.resolve_import(pos, pkg) {
                reference.receiver_type = Some(ty.to_owned());
                reference.import_ordinal = Some(ordinal);
            }
            return;
        }
        if receiver.kind() == "identifier"
            && let Some(pkg) = names::source_text(self.source, receiver)
        {
            reference.import_ordinal = self.plain_scopes.resolve_import(position, pkg);
        }
    }

    pub(super) fn call_owner(&self, range: ByteRange, owner: Owner) -> Option<Option<u32>> {
        Some(match owner {
            Owner::Root => None,
            Owner::Skipped(_) => return None,
            Owner::Emitted(ordinal) => {
                let owner = self.emitted(ordinal)?;
                if owner.range.start() > range.start() || owner.range.end() < range.end() {
                    // File-scoped namespaces also own later siblings in the symbol tree.
                    if owner.kind != SymbolKind::Namespace {
                        return None;
                    }
                    None
                } else {
                    Some(ordinal)
                }
            }
        })
    }

    pub(super) fn reference_cap_reached(&self) -> bool {
        self.extraction.references.len() >= self.limits.max_references.min(MAX_REFERENCES)
    }

    pub(super) fn emit_reference(&mut self, reference: ExtractedReference) {
        // The argument count is fixed-size and included in size_of.
        let bytes = size_of::<ExtractedReference>()
            + reference.name.len()
            + reference.qualifier.as_ref().map_or(0, String::len)
            + reference.receiver_type.as_ref().map_or(0, String::len)
            + reference.receiver_path.as_ref().map_or(0, String::len)
            + reference.receiver_class.as_ref().map_or(0, String::len);
        if self.retained_bytes + bytes <= MAX_RETAINED_BYTES {
            self.retained_bytes += bytes;
            self.extraction.references.push(reference);
        } else {
            self.note_skipped_reference();
        }
    }

    pub(super) fn note_skipped_reference(&mut self) {
        self.extraction.status = ExtractionStatus::Partial;
        self.extraction.skipped_references = self.extraction.skipped_references.saturating_add(1);
    }
}

fn is_regular_call(language: Language, call: Node<'_>) -> bool {
    match language {
        Language::TypeScript | Language::JavaScript => {
            calls::is_jsx_element(call)
                || call.kind() == "call_expression"
                    && call
                        .child_by_field_name("arguments")
                        .is_some_and(|args| args.kind() == "arguments")
        }
        Language::Rust => call.kind() == "call_expression",
        Language::Python => call.kind() == "call",
        _ => false,
    }
}

fn is_decorator_call(mut node: Node<'_>) -> bool {
    for _ in 0..8 {
        let Some(parent) = node.parent() else {
            return false;
        };
        match parent.kind() {
            "decorator" => return true,
            "parenthesized_expression" => node = parent,
            _ => return false,
        }
    }
    false
}

fn import_receiver_name(language: Language, receiver: Node<'_>, source: &[u8]) -> Option<String> {
    match language {
        Language::TypeScript | Language::JavaScript if receiver.kind() == "identifier" => {
            names::source_text(source, receiver).map(str::to_owned)
        }
        Language::Python => calls::plain_scope::dotted_attribute_name(receiver, source),
        _ => None,
    }
}
