use super::Site;
use crate::names;
use rhumbly_core::Language;
use tree_sitter::Node;

/// A JSX element that opens or closes itself. Its closing tag is not a second use.
pub(crate) fn is_jsx_element(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "jsx_opening_element" | "jsx_self_closing_element"
    )
}

/// The component that a JSX element uses. Lower-case and dashed names are intrinsic tags, and a
/// fragment names nothing.
fn jsx_site<'tree>(node: Node<'tree>, source: &[u8]) -> Option<Site<'tree>> {
    let name = node.child_by_field_name("name")?;
    match name.kind() {
        "identifier" => {
            let text = crate::names::source_text(source, name)?;
            let intrinsic =
                text.starts_with(|first: char| first.is_lowercase()) || text.contains('-');
            (!intrinsic).then_some(Site::Named(name, None))
        }
        "member_expression" => Some(Site::Named(
            name.child_by_field_name("property")?,
            Some(name.child_by_field_name("object")?),
        )),
        _ => None,
    }
}

pub(super) fn site<'tree>(
    language: Language,
    node: Node<'tree>,
    source: &[u8],
) -> Option<Site<'tree>> {
    if language != Language::Python && is_jsx_element(node) {
        return jsx_site(node, source);
    }
    let field = match (language, node.kind()) {
        (Language::Python, "call") => "function",
        (Language::TypeScript | Language::JavaScript, "call_expression") => "function",
        (Language::TypeScript | Language::JavaScript, "new_expression") => "constructor",
        _ => return None,
    };
    let Some(callee) = node.child_by_field_name(field) else {
        return Some(Site::Invalid);
    };
    Some(match callee.kind() {
        "identifier" => Site::Named(callee, None),
        "member_expression" | "attribute" => {
            let field = if language == Language::Python {
                "attribute"
            } else {
                "property"
            };
            match (
                callee.child_by_field_name(field),
                callee.child_by_field_name("object"),
            ) {
                (Some(name), Some(receiver))
                    if matches!(
                        name.kind(),
                        "identifier" | "property_identifier" | "private_property_identifier"
                    ) =>
                {
                    Site::Named(name, Some(receiver))
                }
                _ => Site::Invalid,
            }
        }
        "subscript_expression" | "subscript" => Site::Dynamic,
        _ => Site::Unsupported,
    })
}

pub(super) fn python_self(source: &[u8], node: Node<'_>) -> bool {
    let Some(name @ ("self" | "cls")) = names::source_text(source, node) else {
        return false;
    };
    if node.kind() != "identifier" {
        return false;
    }
    let mut ancestor = node.parent();
    for _ in 0..256 {
        let Some(parent) = ancestor else { break };
        if parent.kind() == "lambda" {
            break;
        }
        if parent.kind() == "function_definition" {
            return python_instance_parameter(source, parent)
                .and_then(|parameter| names::source_text(source, parameter))
                == Some(name);
        }
        ancestor = parent.parent();
    }
    false
}

pub(crate) fn python_method(node: Node<'_>) -> bool {
    crate::walk::script::decorated(node)
        .parent()
        .and_then(|body| body.parent())
        .is_some_and(|owner| owner.kind() == "class_definition")
}

pub(crate) fn python_instance_parameter<'tree>(
    source: &[u8],
    node: Node<'tree>,
) -> Option<Node<'tree>> {
    if !python_method(node) {
        return None;
    }
    let decorated = crate::walk::script::decorated(node);
    if decorated != node
        && decorated
            .named_children(&mut decorated.walk())
            .any(|child| {
                child.kind() == "decorator"
                    && names::child(child, "identifier")
                        .and_then(|name| names::source_text(source, name))
                        == Some("staticmethod")
            })
    {
        return None;
    }
    first_parameter(node)
}

pub(crate) fn first_parameter(node: Node<'_>) -> Option<Node<'_>> {
    let parameters = node.child_by_field_name("parameters")?;
    parameters
        .named_children(&mut parameters.walk())
        .find(|parameter| !parameter.is_extra())
        .and_then(parameter_name)
}

pub(crate) fn parameter_name(node: Node<'_>) -> Option<Node<'_>> {
    match node.kind() {
        "identifier" => Some(node),
        "typed_parameter" => names::child(node, "identifier"),
        _ => node
            .child_by_field_name("pattern")
            .or_else(|| node.child_by_field_name("name")),
    }
}
