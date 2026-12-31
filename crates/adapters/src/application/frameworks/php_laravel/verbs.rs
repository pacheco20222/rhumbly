//! HTTP verb and `Route::match` route emission.

use super::{
    super::{argument, children, php},
    LaravelScanner, PendingRoute,
    groups::GroupContext,
    handlers::extract_handler,
    modifiers::RouteModifiers,
};
use crate::{application::MAX_FACT_TEXT_BYTES, php_names::Scope};
use tree_sitter::Node;

struct VerbArguments<'a> {
    verbs: Vec<&'static str>,
    path_argument: Node<'a>,
    handler_argument: Option<Node<'a>>,
}

impl LaravelScanner<'_, '_> {
    pub(super) fn emit_route_call(
        &mut self,
        call: Node<'_>,
        method: &str,
        scope: &Scope,
        group: &GroupContext,
        modifiers: &RouteModifiers,
    ) {
        if modifiers.truncated {
            self.output.truncate();
        }
        let lower_method = method.to_ascii_lowercase();
        if is_unsupported_registration(&lower_method) {
            self.output.truncate();
            return;
        }
        if is_resource_verb(&lower_method) {
            self.emit_resource_call(call, &lower_method, scope, group, modifiers);
            return;
        }
        let Some(parsed) = parse_verb_arguments(call, &lower_method, self.source) else {
            self.output.truncate();
            return;
        };
        let Some(route_literal) = php::literal(parsed.path_argument, self.source)
            .filter(|literal| literal.len() <= MAX_FACT_TEXT_BYTES)
        else {
            self.output.truncate();
            return;
        };
        let handler = parsed
            .handler_argument
            .and_then(|node| extract_handler(node, self.source, scope, group));
        for verb in parsed.verbs {
            if !self.output.running() {
                self.output.truncate();
                break;
            }
            self.emit_single_route(
                group,
                PendingRoute {
                    range: call.byte_range(),
                    raw_literal: route_literal,
                    route_literal,
                    verb,
                    handler: handler.clone(),
                    route_middleware: &modifiers.middleware,
                    force_inferred: false,
                    force_unresolved: modifiers.middleware_unknown,
                },
            );
        }
    }
}

fn parse_verb_arguments<'a>(
    call: Node<'a>,
    lower_method: &str,
    source: &[u8],
) -> Option<VerbArguments<'a>> {
    let arguments = call.child_by_field_name("arguments")?;
    let mut argument_list = children(arguments).filter_map(argument);
    if lower_method == "match" {
        let methods_node = argument_list.next()?;
        let verbs = extract_match_verbs(methods_node, source)?;
        let path_argument = argument_list.next()?;
        return Some(VerbArguments {
            verbs,
            path_argument,
            handler_argument: argument_list.next(),
        });
    }
    let verb = single_http_verb(lower_method)?;
    let path_argument = argument_list.next()?;
    let handler_argument = if matches!(lower_method, "view" | "redirect" | "permanentredirect") {
        None
    } else {
        argument_list.next()
    };
    Some(VerbArguments {
        verbs: vec![verb],
        path_argument,
        handler_argument,
    })
}

pub(super) fn is_resource_verb(lower_method: &str) -> bool {
    matches!(
        lower_method,
        "resource" | "apiresource" | "singleton" | "apisingleton"
    )
}

pub(super) fn is_route_verb(method: &str) -> bool {
    let lower_method = method.to_ascii_lowercase();
    single_http_verb(&lower_method).is_some()
        || lower_method == "match"
        || is_resource_verb(&lower_method)
        || is_unsupported_registration(&lower_method)
}

fn is_unsupported_registration(lower_method: &str) -> bool {
    matches!(lower_method, "resources" | "apiresources" | "fallback")
}

fn single_http_verb(lower_method: &str) -> Option<&'static str> {
    match lower_method {
        "get" | "view" => Some("GET"),
        "post" => Some("POST"),
        "put" => Some("PUT"),
        "patch" => Some("PATCH"),
        "delete" => Some("DELETE"),
        "options" => Some("OPTIONS"),
        "any" | "redirect" | "permanentredirect" => Some("ANY"),
        _ => None,
    }
}

fn extract_match_verbs(node: Node<'_>, source: &[u8]) -> Option<Vec<&'static str>> {
    const MAX_MATCH_VERBS: usize = 16;
    if let Some(verb) = php::literal(node, source) {
        return Some(vec![http_method(verb)?]);
    }
    if node.kind() != "array_creation_expression" {
        return None;
    }
    let mut verbs = Vec::new();
    for element in children(node) {
        if verbs.len() == MAX_MATCH_VERBS || element.kind() != "array_element_initializer" {
            return None;
        }
        let mut parts = children(element);
        let value = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        verbs.push(http_method(php::literal(value, source)?)?);
    }
    (!verbs.is_empty()).then_some(verbs)
}

fn http_method(value: &str) -> Option<&'static str> {
    ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]
        .into_iter()
        .find(|verb| value.eq_ignore_ascii_case(verb))
}
