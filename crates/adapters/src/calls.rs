use crate::names;
use rhumbly_core::{
    ExtractedReference, Language, PathHead, ReceiverKind, ReceiverPath, ReferenceKind,
};
use tree_sitter::Node;

mod go;
pub(crate) mod method_values;
mod path;
mod php;
pub(crate) mod plain_scope;
pub(super) mod receiver_type;
pub(crate) mod script;

pub(crate) use plain_scope::PlainScopes;
pub(crate) use receiver_type::ReceiverTypes;
pub(crate) use script::is_jsx_element;

use self::path::PathPart;

pub(super) enum Site<'tree> {
    Named(Node<'tree>, Option<Node<'tree>>),
    /// A callee chosen at run time, such as PHP's `$fn()`.
    Dynamic,
    /// Call syntax with no spelled name, such as `(f)(1)`, `f()()` or `foo(...)`.
    Unsupported,
    Invalid,
}

pub(super) fn site<'tree>(
    language: Language,
    node: Node<'tree>,
    source: &[u8],
) -> Option<Site<'tree>> {
    let name_and_receiver = match (language, node.kind()) {
        (Language::Rust, "call_expression") => {
            node.child_by_field_name("function").and_then(rust_name)
        }
        (Language::Rust, "macro_invocation") => {
            node.child_by_field_name("macro").and_then(rust_name)
        }
        (Language::CSharp, "invocation_expression") => {
            node.child_by_field_name("function").and_then(csharp_name)
        }
        (Language::CSharp, "object_creation_expression") => {
            node.child_by_field_name("type").and_then(csharp_name)
        }
        (Language::CSharp, "implicit_object_creation_expression") => {
            return Some(Site::Unsupported);
        }
        (Language::Go, _) => return go::site(node),
        (Language::Php, _) => return php::site(node, source),
        (Language::TypeScript | Language::JavaScript | Language::Python, _) => {
            return script::site(language, node, source);
        }
        _ => return None,
    };
    Some(
        name_and_receiver.map_or(Site::Unsupported, |(name, receiver)| {
            Site::Named(name, receiver)
        }),
    )
}

fn rust_name(mut node: Node<'_>) -> Option<(Node<'_>, Option<Node<'_>>)> {
    if node.kind() == "generic_function" {
        node = node.child_by_field_name("function")?;
    }
    match node.kind() {
        "identifier" => Some((node, None)),
        "scoped_identifier" => Some((
            node.child_by_field_name("name")?,
            node.child_by_field_name("path"),
        )),
        "field_expression" => {
            let name = node.child_by_field_name("field")?;
            (name.kind() == "field_identifier").then(|| (name, node.child_by_field_name("value")))
        }
        _ => None,
    }
}

fn csharp_name(node: Node<'_>) -> Option<(Node<'_>, Option<Node<'_>>)> {
    let (name, receiver) = match node.kind() {
        "identifier" | "generic_name" | "predefined_type" => (node, None),
        "member_access_expression" | "alias_qualified_name" | "qualified_name" => {
            match path::part(node) {
                PathPart::Segment(name, receiver) => (name, receiver),
                PathPart::Expression => return None,
            }
        }
        "conditional_access_expression" => {
            let binding = names::child(node, "member_binding_expression")?;
            (
                binding.child_by_field_name("name")?,
                node.child_by_field_name("condition"),
            )
        }
        _ => return None,
    };
    Some((path::csharp_identifier(name)?, receiver))
}

pub(super) fn reference(
    source: &[u8],
    node: Node<'_>,
    callee: (Node<'_>, Option<Node<'_>>),
    enclosing: Option<u32>,
    receiver_types: &mut ReceiverTypes,
    reference_kind: ReferenceKind,
    infer_receiver: bool,
) -> Option<ExtractedReference> {
    let (name, receiver) = callee;
    let text = names::source_text(source, name)?;
    if text.chars().count() > names::MAX_NAME_CHARS
        || name.start_byte() < node.start_byte()
        || name.end_byte() > node.end_byte()
        || source.get(node.byte_range()).is_none()
    {
        return None;
    }
    let (kind, qualifier) = receiver.map_or(Some((ReceiverKind::None, None)), |receiver| {
        if receiver_types.language == Language::Python && script::python_self(source, receiver) {
            Some((ReceiverKind::SelfLike, None))
        } else {
            path::normalize(source, receiver, name.parent() == Some(receiver))
        }
    })?;
    let infer_receiver = infer_receiver
        && !(receiver_types.language == Language::Go
            && node.kind() == "type_conversion_expression");
    let (receiver_type, receiver_path, dynamic_receiver) = receiver
        .filter(|_| infer_receiver && kind == ReceiverKind::Expression)
        .map_or((None, None, false), |receiver| {
            receiver_types.infer(source, receiver)
        });
    // An expression records the class that its static chain starts from.
    let receiver_class = receiver
        .filter(|_| infer_receiver && receiver_types.language == Language::Php)
        .filter(|_| kind == ReceiverKind::Path || starts_from_class(receiver_path.as_deref()))
        .and_then(|receiver| receiver_types.written_class(source, receiver));
    Some(ExtractedReference {
        kind: reference_kind,
        name: text.to_owned(),
        qualifier,
        receiver: kind,
        receiver_type,
        receiver_path,
        receiver_class,
        plain_scope: None,
        import_ordinal: None,
        argument_count: (!dynamic_receiver)
            .then(|| crate::arity::arguments(receiver_types.language, node, source))
            .flatten(),
        name_range: names::range(name)?,
        range: names::range(node)?,
        enclosing,
    })
}

/// Whether a receiver path starts from a static call, or stands for one that has no path.
fn starts_from_class(path: Option<&str>) -> bool {
    path.and_then(ReceiverPath::parse)
        .is_some_and(|path| matches!(path.head, PathHead::Static(_) | PathHead::Unknown))
}
