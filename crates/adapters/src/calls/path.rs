use crate::names;
use rhumbly_core::ReceiverKind;
use tree_sitter::Node;

pub(super) enum PathPart<'tree> {
    Segment(Node<'tree>, Option<Node<'tree>>),
    Expression,
}

pub(super) fn part(node: Node<'_>) -> PathPart<'_> {
    let prefix = match node.kind() {
        "scoped_identifier" | "scoped_type_identifier" => "path",
        "qualified_name" => "qualifier",
        "alias_qualified_name" => "alias",
        // PHP `$this->name` has the same kind but reads a value, with its receiver in `object`.
        "member_access_expression" if node.child_by_field_name("object").is_none() => "expression",
        _ => return PathPart::Expression,
    };
    node.child_by_field_name("name")
        .map_or(PathPart::Expression, |name| {
            PathPart::Segment(name, node.child_by_field_name(prefix))
        })
}

pub(super) fn csharp_identifier(node: Node<'_>) -> Option<Node<'_>> {
    match node.kind() {
        "generic_name" => names::child(node, "identifier"),
        "identifier" | "predefined_type" => Some(node),
        _ => None,
    }
}

pub(super) fn normalize(
    source: &[u8],
    receiver: Node<'_>,
    exclude_terminal: bool,
) -> Option<(ReceiverKind, Option<String>)> {
    // Rust `crate::f`, `self::f` and `super::f` name a module, which queries resolve.
    let module_keyword = matches!(receiver.kind(), "crate" | "self" | "super")
        && receiver
            .parent()
            .is_some_and(|parent| parent.kind() == "scoped_identifier");
    if !module_keyword && let Some(keyword) = keyword(source, receiver) {
        return Some((keyword, None));
    }
    if !is_syntactic_path(receiver) {
        return Some((ReceiverKind::Expression, None));
    }
    if matches!(receiver.kind(), "namespace_name" | "relative_name")
        || receiver.kind() == "qualified_name" && receiver.child_by_field_name("prefix").is_some()
    {
        return super::php::qualifier(source, receiver, exclude_terminal);
    }

    let mut segments = Vec::new();
    let mut chars = 0;
    let mut node = receiver;
    loop {
        if node.has_error() {
            return None;
        }
        match path_segment(node)? {
            PathPart::Segment(name, next) => {
                let text = names::source_text(source, name)?;
                chars += text.chars().count() + usize::from(!segments.is_empty());
                if chars > names::MAX_CONTAINER_CHARS {
                    return None;
                }
                segments.push(text);
                let Some(next) = next else { break };
                node = next;
            }
            PathPart::Expression => return Some((ReceiverKind::Expression, None)),
        }
    }
    segments.reverse();
    Some((ReceiverKind::Path, Some(segments.join("."))))
}

/// Whether the grammar guarantees `receiver` is a type, namespace or module path.
///
/// Value receivers (Rust `a.b()`, C# `x.Foo()`, PHP `$x->m()`) can be variables, so they are
/// never recorded as paths. C# `x.Foo()` is ambiguous between variable and type.
fn is_syntactic_path(receiver: Node<'_>) -> bool {
    receiver.kind() == "relative_name"
        || receiver.parent().is_some_and(|parent| {
            matches!(
                parent.kind(),
                "scoped_identifier"
                    | "scoped_type_identifier"
                    | "qualified_name"
                    | "alias_qualified_name"
                    | "scoped_call_expression"
            )
        })
}

fn path_segment(mut node: Node<'_>) -> Option<PathPart<'_>> {
    if node.kind() == "generic_type" {
        node = node.child_by_field_name("type")?;
    }
    let (name, prefix) = match node.kind() {
        "identifier" | "predefined_type" | "type_identifier" | "name" | "crate" | "super"
        | "self" | "field_identifier" | "generic_name" => (node, None),
        _ => match part(node) {
            PathPart::Segment(name, prefix) => (name, prefix),
            PathPart::Expression => return Some(PathPart::Expression),
        },
    };
    if !matches!(
        name.kind(),
        "identifier"
            | "predefined_type"
            | "type_identifier"
            | "name"
            | "crate"
            | "super"
            | "self"
            | "field_identifier"
            | "generic_name"
    ) {
        return Some(PathPart::Expression);
    }
    let name = if name.kind() == "generic_name" {
        csharp_identifier(name)?
    } else {
        name
    };
    Some(PathPart::Segment(name, prefix))
}

/// Classifies receivers that are keywords for the current or base type, never a path.
fn keyword(source: &[u8], node: Node<'_>) -> Option<ReceiverKind> {
    match node.kind() {
        "self" | "this" | "crate" | "super" => Some(ReceiverKind::SelfLike),
        "base" => Some(ReceiverKind::SuperLike),
        "relative_scope" => Some(if names::source_text(source, node) == Some("parent") {
            ReceiverKind::SuperLike
        } else {
            ReceiverKind::SelfLike
        }),
        "variable_name" => {
            (names::source_text(source, node) == Some("$this")).then_some(ReceiverKind::SelfLike)
        }
        // Only Rust's `scoped_identifier` has an identifier path head.
        "identifier" | "type_identifier"
            if node
                .parent()
                .is_some_and(|parent| parent.kind() == "scoped_identifier")
                && names::source_text(source, node) == Some("Self") =>
        {
            Some(ReceiverKind::SelfLike)
        }
        _ => None,
    }
}
