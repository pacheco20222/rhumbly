//! Controller action handlers, class references, and middleware argument extraction.

use super::{
    super::{argument, children, php, text},
    groups::GroupContext,
    is_closure,
};
use crate::{
    application::MAX_FACT_TEXT_BYTES,
    php_names::{Scope, qualify},
};
use tree_sitter::Node;

#[derive(Clone)]
pub(super) struct HandlerName {
    pub(super) resolved: String,
    pub(super) relative: Option<String>,
}

impl HandlerName {
    fn typed(resolved: String) -> Self {
        Self {
            resolved,
            relative: None,
        }
    }

    fn string(raw: &str, resolved: String) -> Self {
        Self {
            resolved,
            relative: (!raw.starts_with('\\')).then(|| raw.to_owned()),
        }
    }

    pub(super) fn method(self, method: &str) -> Self {
        Self {
            resolved: format!("{}::{method}", self.resolved),
            relative: self.relative.map(|name| format!("{name}::{method}")),
        }
    }

    /// A copy that is at most one byte over the fact limit, so that an
    /// oversized name is still reported without being copied for each route.
    pub(super) fn clipped(&self) -> Self {
        let clip = |name: &str| name[..name.ceil_char_boundary(MAX_FACT_TEXT_BYTES + 1)].to_owned();
        Self {
            resolved: clip(&self.resolved),
            relative: self.relative.as_deref().map(clip),
        }
    }

    pub(super) fn in_namespace(mut self, namespace: &str) -> Self {
        if !namespace.is_empty()
            && let Some(relative) = &self.relative
        {
            self.resolved = qualify(namespace.trim_start_matches('\\'), relative);
            self.relative = (!namespace.starts_with('\\')).then(|| self.resolved.clone());
        }
        self
    }
}

pub(super) fn extract_handler(
    node: Node<'_>,
    source: &[u8],
    scope: &Scope,
    group: &GroupContext,
) -> Option<HandlerName> {
    let handler = if is_closure(node) {
        HandlerName::typed(String::from("closure"))
    } else if node.kind() == "array_creation_expression" {
        extract_array_handler(node, source, scope)?
    } else if let Some(class_name) = php::class_constant(node, source) {
        HandlerName::typed(scope.resolve(class_name))
    } else {
        let literal = php::literal(node, source)?;
        if let Some((class, method)) = literal.split_once('@') {
            HandlerName::string(class, scope.resolve(class)).method(method)
        } else if let Some(controller) = &group.controller {
            controller.clipped().method(literal)
        } else {
            HandlerName::string(literal, literal.trim_start_matches('\\').to_owned())
        }
    };
    Some(handler.in_namespace(&group.namespace))
}

fn extract_array_handler(node: Node<'_>, source: &[u8], scope: &Scope) -> Option<HandlerName> {
    let mut elements = children(node).filter(|part| part.kind() == "array_element_initializer");
    let first_value = elements
        .next()
        .and_then(|element| children(element).next())?;
    let second_value = elements
        .next()
        .and_then(|element| children(element).next())?;
    let class = resolve_class_reference(first_value, source, scope)?;
    Some(class.method(php::literal(second_value, source)?))
}

pub(super) fn resolve_class_reference(
    node: Node<'_>,
    source: &[u8],
    scope: &Scope,
) -> Option<HandlerName> {
    if let Some(class) = php::class_constant(node, source) {
        return Some(HandlerName::typed(scope.resolve(class)));
    }
    let class = php::literal(node, source)?;
    Some(HandlerName::string(class, scope.resolve(class)))
}

const MAX_MIDDLEWARE_DEPTH: usize = 64;
const MAX_MIDDLEWARE_NAMES: usize = 256;

#[derive(Default)]
pub(super) struct MiddlewareScan {
    pub(super) unknown: bool,
    pub(super) truncated: bool,
}

pub(super) fn collect_middleware_arguments(
    call: Node<'_>,
    source: &[u8],
    middleware: &mut Vec<String>,
) -> MiddlewareScan {
    let mut result = MiddlewareScan::default();
    let Some(arguments) = call.child_by_field_name("arguments") else {
        return result;
    };
    for argument_node in children(arguments).filter_map(argument) {
        let scan = collect_middleware_node(argument_node, source, middleware);
        result.unknown |= scan.unknown;
        result.truncated |= scan.truncated;
    }
    result
}

pub(super) fn collect_middleware_node(
    root: Node<'_>,
    source: &[u8],
    middleware: &mut Vec<String>,
) -> MiddlewareScan {
    let mut stack = vec![(root, 0usize)];
    let mut result = MiddlewareScan::default();
    while let Some((node, depth)) = stack.pop() {
        if let Some(literal) = php::literal(node, source)
            .or_else(|| php::class_constant(node, source).and_then(|_| text(node, source)))
        {
            if middleware.len() >= MAX_MIDDLEWARE_NAMES {
                result.truncated = true;
                break;
            }
            middleware.push(literal.to_owned());
        } else if node.kind() == "array_creation_expression" && depth < MAX_MIDDLEWARE_DEPTH {
            let values: Vec<_> = children(node)
                .filter(|el| el.kind() == "array_element_initializer")
                .filter_map(|el| {
                    let mut parts = children(el);
                    let value = parts.next()?;
                    if value.kind() == "variadic_unpacking" || parts.next().is_some() {
                        result.unknown = true;
                        return None;
                    }
                    Some(value)
                })
                .collect();
            stack.extend(values.into_iter().rev().map(|value| (value, depth + 1)));
        } else {
            result.unknown = true;
            result.truncated |= node.kind() == "array_creation_expression";
        }
    }
    result
}
