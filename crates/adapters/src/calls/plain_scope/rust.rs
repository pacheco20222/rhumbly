use super::{
    bindings::{Bindings, Module},
    scan::{Allowance, Path, Range, Step, bound_names, field_text, range_of, walk},
};
use crate::names;
use tree_sitter::Node;

const ITEM_SCOPES: &[&str] = &[
    "block",
    "declaration_list",
    "closure_expression",
    "match_arm",
];
const CONDITION_SCOPES: &[&str] = &["if_expression", "while_expression", "match_arm"];

pub(super) fn collect(
    root: Node<'_>,
    source: &[u8],
    allowance: &mut Allowance,
    bindings: &mut Bindings,
) -> Option<()> {
    // Level of a `cfg` attribute whose item has not come yet.
    let mut cfg = None;
    walk(
        root,
        |kind| ITEM_SCOPES.contains(&kind) || CONDITION_SCOPES.contains(&kind),
        allowance,
        |path, node, allowance| {
            let conditional = cfg == Some(path.depth());
            if node.kind() == "attribute_item" {
                if is_cfg(node, source) {
                    cfg = Some(path.depth());
                }
            } else if !node.is_extra() && cfg.is_some_and(|level| path.depth() <= level) {
                cfg = None;
            }
            if node.kind() == "function_item" {
                return function(path, node, source, conditional, allowance, bindings);
            }
            visit(path, node, source, allowance, bindings)
        },
    )
}

fn visit(
    path: &Path<'_>,
    node: Node<'_>,
    source: &[u8],
    allowance: &mut Allowance,
    bindings: &mut Bindings,
) -> Option<()> {
    let (field, scope) = match node.kind() {
        "mod_item" => return module(path, node, source, allowance, bindings),
        "use_declaration" => return import(path, node, source, allowance, bindings),
        "function_signature_item" | "static_item" if path.ancestor_is(2, "foreign_mod_item") => {
            return foreign_item(path, node, source, bindings);
        }
        "const_item"
        | "static_item"
        | "struct_item"
        | "enum_item"
        | "union_item"
        | "type_item"
        | "trait_item"
        | "extern_crate_declaration" => {
            return item(path, node, source, allowance, bindings);
        }
        "closure_expression" => ("parameters", range_of(node)),
        "match_arm" => ("pattern", range_of(node)),
        "for_expression" => (
            "pattern",
            range_of(node.child_by_field_name("body").unwrap_or(node)),
        ),
        "let_declaration" => ("pattern", after(path, node, ITEM_SCOPES, allowance)?),
        "let_condition" => ("pattern", after(path, node, CONDITION_SCOPES, allowance)?),
        _ => return Some(()),
    };
    match node.child_by_field_name(field) {
        Some(pattern) => bind(pattern, source, scope, allowance, bindings),
        None => Some(()),
    }
}

fn is_cfg(attribute_item: Node<'_>, source: &[u8]) -> bool {
    names::child(attribute_item, "attribute")
        .and_then(|attribute| attribute.named_child(0))
        .and_then(|name| names::source_text(source, name))
        == Some("cfg")
}

/// From the end of a `let` to the end of the scope around it.
fn after(
    path: &Path<'_>,
    node: Node<'_>,
    kinds: &[&str],
    allowance: &mut Allowance,
) -> Option<Range> {
    let scope = path.enclosing(kinds, allowance)?;
    Some((node.end_byte(), scope.end_byte()))
}

fn enclosing(path: &Path<'_>, allowance: &mut Allowance) -> Option<Range> {
    path.enclosing(ITEM_SCOPES, allowance).map(range_of)
}

fn item(
    path: &Path<'_>,
    node: Node<'_>,
    source: &[u8],
    allowance: &mut Allowance,
    bindings: &mut Bindings,
) -> Option<()> {
    if let Some(name) = field_text(node, "name", source) {
        bindings.add_binding(name, enclosing(path, allowance)?);
    }
    Some(())
}

/// `extern "C" { fn name(); }` declares the name in the scope around the block.
fn foreign_item(
    path: &Path<'_>,
    node: Node<'_>,
    source: &[u8],
    bindings: &mut Bindings,
) -> Option<()> {
    if let (Some(name), Some(scope)) = (field_text(node, "name", source), path.ancestor(3)) {
        bindings.add_binding(name, range_of(scope));
    }
    Some(())
}

fn module(
    path: &Path<'_>,
    node: Node<'_>,
    source: &[u8],
    allowance: &mut Allowance,
    bindings: &mut Bindings,
) -> Option<()> {
    item(path, node, source, allowance, bindings)?;
    if let Some(body) = node.child_by_field_name("body") {
        let in_module = path.depth() == 1 || path.ancestor_is(2, "mod_item");
        bindings.modules.push(Module {
            body: range_of(body),
            parent: path.ancestor(1).filter(|_| in_module).map(range_of),
            imports_parent: false,
        });
    }
    Some(())
}

fn function(
    path: &Path<'_>,
    node: Node<'_>,
    source: &[u8],
    conditional: bool,
    allowance: &mut Allowance,
    bindings: &mut Bindings,
) -> Option<()> {
    let is_method = path.ancestor_is(1, "declaration_list")
        && (path.ancestor_is(2, "impl_item") || path.ancestor_is(2, "trait_item"));
    if !is_method && let Some(name) = field_text(node, "name", source) {
        let scope = enclosing(path, allowance)?;
        // Under another `cfg` the name can come from an import or another module.
        bindings.add_function(name, scope, node.start_byte(), !conditional);
    }
    match node.child_by_field_name("parameters") {
        Some(parameters) => bind(parameters, source, range_of(node), allowance, bindings),
        None => Some(()),
    }
}

fn import(
    path: &Path<'_>,
    node: Node<'_>,
    source: &[u8],
    allowance: &mut Allowance,
    bindings: &mut Bindings,
) -> Option<()> {
    let Some(argument) = node.child_by_field_name("argument") else {
        return Some(());
    };
    let scope = enclosing(path, allowance)?;
    if path.ancestor_is(2, "mod_item") && is_parent_glob(argument, source) {
        return import_parent(scope, allowance, bindings);
    }
    let mut glob = false;
    let mut names = Vec::new();
    let mut pending = vec![argument];
    while let Some(part) = pending.pop() {
        allowance.charge()?;
        match part.kind() {
            "identifier" => names.push(part),
            "scoped_identifier" => names.extend(part.child_by_field_name("name")),
            "use_as_clause" => names.extend(part.child_by_field_name("alias")),
            "use_list" => pending.extend(part.named_children(&mut part.walk())),
            "scoped_use_list" => pending.extend(part.child_by_field_name("list")),
            "use_wildcard" => glob = true,
            _ => {}
        }
    }
    if glob {
        bindings.open_scopes.push(scope);
    }
    for part_node in names {
        if let Some(name) = names::source_text(source, part_node) {
            bindings.bind_or_import(name, range_of(part_node), scope, false);
        }
    }
    Some(())
}

/// Marks the inline module with this body as one that sees the items of its parent.
fn import_parent(body: Range, allowance: &mut Allowance, bindings: &mut Bindings) -> Option<()> {
    for module in bindings.modules.iter_mut().rev() {
        allowance.charge()?;
        if module.body == body {
            module.imports_parent = true;
            break;
        }
    }
    Some(())
}

fn is_parent_glob(argument: Node<'_>, source: &[u8]) -> bool {
    argument.kind() == "use_wildcard"
        && names::source_text(source, argument)
            .is_some_and(|text| text.split_whitespace().collect::<String>() == "super::*")
}

/// Binds every identifier of a pattern, including constants, which are not told apart.
fn bind(
    pattern: Node<'_>,
    source: &[u8],
    scope: Range,
    allowance: &mut Allowance,
    bindings: &mut Bindings,
) -> Option<()> {
    bound_names(pattern, source, allowance, pattern_step, |name, _| {
        bindings.add_binding(name, scope);
    })
}

fn pattern_step(node: Node<'_>) -> Step<'_> {
    match node.kind() {
        "identifier" | "shorthand_field_identifier" => Step::Name,
        "scoped_identifier" | "type_identifier" | "primitive_type" | "generic_type" => Step::Skip,
        "field_pattern" => Step::Into(
            node.child_by_field_name("pattern")
                .or_else(|| node.child_by_field_name("name")),
        ),
        "parameter" => Step::Into(node.child_by_field_name("pattern")),
        "tuple_struct_pattern" | "struct_pattern" => Step::Except(node.child_by_field_name("type")),
        "match_pattern" => Step::Except(node.child_by_field_name("condition")),
        _ => Step::Except(None),
    }
}
