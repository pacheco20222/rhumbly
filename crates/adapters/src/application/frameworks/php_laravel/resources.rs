//! Laravel `Route::resource`, `Route::apiResource`, `Route::singleton`, and `Route::apiSingleton`.

use super::{
    super::{argument, children, php, text},
    LaravelScanner, PendingRoute,
    groups::GroupContext,
    handlers::{HandlerName, resolve_class_reference},
    modifiers::{RouteModifiers, collect_string_list_exact},
};
use crate::{application::MAX_FACT_TEXT_BYTES, php_names::Scope};

mod actions;
mod parameters;
use actions::{build_actions, fallback_actions};
pub(super) use parameters::{insert_parameter, parse_bool_literal, parse_parameters_array};
use std::collections::HashMap;
use tree_sitter::Node;

struct ResourceDeclaration<'a> {
    resource_name: &'a str,
    controller: Option<HandlerName>,
    options: ResourceOptions,
}

#[derive(Default)]
struct ResourceOptions {
    only: Option<Option<Vec<String>>>,
    except: Option<Option<Vec<String>>>,
    parameters: HashMap<String, String>,
    parameters_unknown: bool,
    parameters_limited: bool,
    shallow: Option<bool>,
    shallow_unknown: bool,
    middleware: Vec<String>,
    unknown_option: bool,
    truncated: bool,
}

impl LaravelScanner<'_, '_> {
    pub(super) fn emit_resource_call(
        &mut self,
        call: Node<'_>,
        method: &str,
        scope: &Scope,
        group: &GroupContext,
        modifiers: &RouteModifiers,
    ) {
        let lower = method.to_ascii_lowercase();
        let is_singleton = matches!(lower.as_str(), "singleton" | "apisingleton");
        let api_only = matches!(lower.as_str(), "apiresource" | "apisingleton");
        let Some(decl) = parse_resource_declaration(call, self.source, scope) else {
            self.output.truncate();
            return;
        };
        if decl.options.truncated {
            self.output.truncate();
        }
        let only = modifiers.only.as_ref().or(decl.options.only.as_ref());
        let except = modifiers.except.as_ref().or(decl.options.except.as_ref());
        let filter_unknown = matches!(only, Some(None)) || matches!(except, Some(None));
        let only_list = only.and_then(|opt| opt.as_deref());
        let except_list = except.and_then(|opt| opt.as_deref());

        let mut middleware = decl.options.middleware.clone();
        middleware.extend_from_slice(&modifiers.middleware);

        let actions = match build_actions(&decl, modifiers, is_singleton, api_only, filter_unknown)
        {
            Some(actions) => actions,
            None => {
                self.output.truncate();
                fallback_actions(is_singleton, api_only, modifiers)
            }
        };
        let name = decl.resource_name;
        let raw_literal = &name[..name.floor_char_boundary(MAX_FACT_TEXT_BYTES)];
        for item in actions {
            if !self.output.running() {
                self.output.truncate();
                break;
            }
            if !filter_unknown && !allows_action(item.action, only_list, except_list) {
                continue;
            }
            let handler = decl.controller.as_ref().map(|class| {
                class
                    .clipped()
                    .in_namespace(&group.namespace)
                    .method(item.action)
            });
            for verb in item.verbs {
                if !self.output.running() {
                    self.output.truncate();
                    return;
                }
                self.emit_single_route(
                    group,
                    PendingRoute {
                        range: call.byte_range(),
                        raw_literal,
                        route_literal: &item.path,
                        verb,
                        handler: handler.clone(),
                        route_middleware: &middleware,
                        force_inferred: true,
                        force_unresolved: !item.known,
                    },
                );
            }
        }
    }
}

fn parse_resource_declaration<'a>(
    call: Node<'_>,
    source: &'a [u8],
    scope: &Scope,
) -> Option<ResourceDeclaration<'a>> {
    let arguments = call.child_by_field_name("arguments")?;
    let mut argument_list = children(arguments).filter_map(argument);
    let name_argument = argument_list.next()?;
    let controller_argument = argument_list.next()?;
    let resource_name = php::literal(name_argument, source)?;
    let controller = resolve_class_reference(controller_argument, source, scope);
    let options = argument_list
        .next()
        .map_or_else(ResourceOptions::default, |node| {
            extract_resource_options(node, source)
        });
    Some(ResourceDeclaration {
        resource_name,
        controller,
        options,
    })
}

fn allows_action(action: &str, only: Option<&[String]>, except: Option<&[String]>) -> bool {
    if let Some(allowed) = only
        && !allowed.iter().any(|candidate| candidate == action)
    {
        return false;
    }
    if let Some(blocked) = except
        && blocked.iter().any(|candidate| candidate == action)
    {
        return false;
    }
    true
}

fn extract_resource_options(node: Node<'_>, source: &[u8]) -> ResourceOptions {
    let mut opts = ResourceOptions::default();
    if node.kind() != "array_creation_expression" {
        opts.unknown_option = true;
        return opts;
    }
    for element in children(node) {
        if element.kind() != "array_element_initializer" {
            continue;
        }
        let mut parts = children(element);
        let (Some(key_node), Some(value_node)) = (parts.next(), parts.next()) else {
            opts.unknown_option = true;
            continue;
        };
        match php::literal(key_node, source) {
            Some("only") => opts.only = Some(collect_string_list_exact(value_node, source)),
            Some("except") => opts.except = Some(collect_string_list_exact(value_node, source)),
            Some("parameters") => {
                match parse_parameters_array(value_node, source, &mut opts.parameters) {
                    Ok(known) => opts.parameters_unknown |= !known,
                    Err(()) => opts.parameters_limited = true,
                }
            }
            Some("shallow") => match parse_bool_literal(value_node, source) {
                Some(flag) => opts.shallow = Some(flag),
                None => opts.shallow_unknown = true,
            },
            Some("middleware") => {
                let scan = super::handlers::collect_middleware_node(
                    value_node,
                    source,
                    &mut opts.middleware,
                );
                opts.unknown_option |= scan.unknown;
                opts.truncated |= scan.truncated;
            }
            Some("names" | "as" | "where" | "missing") => {}
            _ => opts.unknown_option = true,
        }
    }
    opts
}
