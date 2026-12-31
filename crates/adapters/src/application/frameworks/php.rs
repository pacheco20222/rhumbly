use super::{argument, children, php_laravel, quoted, text};
use crate::{
    Language,
    application::{AppCategory, AppExtraction, AppLimits, Emitter},
    php_names::Namespaces,
};
use rhumbly_core::Certainty::Explicit;
use tree_sitter::Node;

pub(super) fn extract(
    id: &'static str,
    path: &str,
    source: &[u8],
    limits: AppLimits,
) -> AppExtraction {
    let mut namespaces = Namespaces::default();
    super::extract(
        id,
        Language::Php,
        source,
        limits,
        |node, bytes, emitter| match node.kind() {
            "program" => {
                namespaces = Namespaces::read(node, bytes, emitter);
                php_laravel::scan_program(node, path, bytes, &namespaces, emitter);
            }
            "attribute" => symfony_route(node, bytes, emitter),
            "member_call_expression" => binding(node, bytes, emitter),
            _ => {}
        },
    )
}

fn symfony_route(node: Node<'_>, source: &[u8], emitter: &mut Emitter) {
    let route = (|| {
        let name = text(children(node).next()?, source)?;
        if !matches!(
            name.trim_start_matches('\\'),
            "Route"
                | "Symfony\\Component\\Routing\\Attribute\\Route"
                | "Symfony\\Component\\Routing\\Annotation\\Route"
        ) {
            return None;
        }
        let arguments = node.child_by_field_name("parameters")?;
        let path = children(arguments)
            .enumerate()
            .find(|(index, arg)| {
                arg.child_by_field_name("name")
                    .map_or(*index == 0, |name| text(name, source) == Some("path"))
            })?
            .1;
        literal(argument(path)?, source)
    })();
    if let Some(route) = route {
        emitter.emit(node.byte_range(), AppCategory::Route, route, None, Explicit);
    }
}

fn binding(node: Node<'_>, source: &[u8], emitter: &mut Emitter) {
    let registration = (|| {
        let receiver = node.child_by_field_name("object")?;
        if receiver.kind() != "member_access_expression"
            || text(receiver.child_by_field_name("object")?, source)? != "$this"
            || text(receiver.child_by_field_name("name")?, source)? != "app"
            || !matches!(
                text(node.child_by_field_name("name")?, source)?,
                "bind" | "singleton"
            )
        {
            return None;
        }
        let args = node.child_by_field_name("arguments")?;
        let mut arguments = children(args).filter_map(argument);
        let service = binding_name(arguments.next()?, source)?;
        let implementation = arguments.next().and_then(|arg| binding_name(arg, source));
        Some((service, implementation))
    })();
    if let Some((service, implementation)) = registration {
        emitter.emit(
            node.byte_range(),
            AppCategory::DiRegistration,
            service,
            implementation,
            Explicit,
        );
    }
}

pub(crate) fn literal<'a>(node: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    if !matches!(node.kind(), "string" | "encapsed_string")
        || !children(node).all(|child| matches!(child.kind(), "string_content" | "escape_sequence"))
    {
        return None;
    }
    quoted(node, source)
}

pub(crate) fn class_constant<'a>(node: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    if node.kind() != "class_constant_access_expression" {
        return None;
    }
    let mut parts = children(node);
    let class_node = parts.next()?;
    if matches!(
        class_node.kind(),
        "name" | "qualified_name" | "relative_name"
    ) && text(parts.next()?, source)?.eq_ignore_ascii_case("class")
    {
        return text(class_node, source);
    }
    None
}

pub(super) fn binding_name<'a>(node: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    class_constant(node, source).or_else(|| literal(node, source))
}
