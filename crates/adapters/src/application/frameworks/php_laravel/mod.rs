//! Laravel route extraction across route files, bootstrap definitions, and panel providers.

mod bootstrap;
mod groups;
mod handlers;
mod modifiers;
mod provider_calls;
mod resources;
mod verbs;

pub(crate) use bootstrap::{
    extract_with_routing_claims, is_provider_entry, laravel_root, resolve_route_file_expression,
    route_file_root,
};
pub(crate) use groups::{
    GroupContext, apply_chain_modifier, apply_group_array, is_laravel_route,
    is_outermost_member_call, is_route_group, method_name, unwrap_route_chain,
};

pub(crate) use provider_calls::ProviderCalls;

use super::children;
use crate::{
    application::{Emitter, MAX_FACT_TEXT_BYTES, php_routes::PhpRoute},
    php_names::Namespaces,
};
use modifiers::RouteModifiers;
use rhumbly_core::Certainty::{Explicit, Inferred, Unresolved};
use std::ops::Range;
use tree_sitter::Node;

struct LaravelScanner<'a, 'b> {
    path: &'a str,
    source: &'a [u8],
    namespaces: &'a Namespaces,
    output: &'b mut Emitter,
    depth: usize,
    provider_calls: Option<ProviderCalls>,
}

struct PendingRoute<'a> {
    range: Range<usize>,
    raw_literal: &'a str,
    route_literal: &'a str,
    verb: &'a str,
    handler: Option<handlers::HandlerName>,
    route_middleware: &'a [String],
    force_inferred: bool,
    force_unresolved: bool,
}

pub(super) fn scan_program(
    root: Node<'_>,
    path: &str,
    source: &[u8],
    namespaces: &Namespaces,
    output: &mut Emitter,
) {
    let mut group = GroupContext {
        in_bootstrap_or_then: path == "bootstrap/app.php" || path.ends_with("/bootstrap/app.php"),
        ..GroupContext::default()
    };
    let provider_calls = ProviderCalls::read(root, source, namespaces, output.max_depth, || {
        output.running()
    });
    if provider_calls.is_none() {
        output.truncate();
    }
    let mut scanner = LaravelScanner {
        path,
        source,
        namespaces,
        output,
        depth: 0,
        provider_calls,
    };
    scanner.scan_node(root, &mut group, None);
}

impl LaravelScanner<'_, '_> {
    pub(super) fn descend(
        &mut self,
        node: Node<'_>,
        group: &mut GroupContext,
        panel_prefix: Option<&Option<String>>,
    ) {
        if !self.output.running() {
            return;
        }
        if self.depth >= self.output.max_depth {
            if node.named_child_count() > 0 {
                self.output.truncate();
            }
            return;
        }
        self.depth += 1;
        self.scan_node(node, group, panel_prefix);
        self.depth -= 1;
    }

    fn descend_closure(&mut self, closure: Node<'_>, group: &mut GroupContext) {
        if let Some(body) = closure.child_by_field_name("body") {
            self.descend(body, group, None);
        }
    }

    fn scan_node(
        &mut self,
        node: Node<'_>,
        group: &mut GroupContext,
        panel_prefix: Option<&Option<String>>,
    ) {
        if !self.output.running() {
            return;
        }
        match node.kind() {
            "class_declaration" => {
                if bootstrap::extends_panel_provider(node, self.source) {
                    let extracted = bootstrap::extract_panel_prefix(node, self.source);
                    self.scan_children(node, group, Some(&extracted));
                } else {
                    self.scan_children(node, group, panel_prefix);
                }
            }
            "method_declaration"
                if bootstrap::is_provider_entry(node, self.source)
                    && self
                        .provider_calls
                        .as_ref()
                        .is_some_and(|calls| !calls.is_opaque(node, self.source))
                    || panel_prefix.is_some()
                        && bootstrap::panel_receiver(node, self.source).is_some() =>
            {
                self.scan_children(node, group, panel_prefix);
            }
            "anonymous_function"
            | "arrow_function"
            | "function_definition"
            | "method_declaration" => {
                let mut inner = group.clone();
                inner.prefixes.push(None);
                self.scan_children(node, &mut inner, panel_prefix);
            }
            "member_call_expression" => self.handle_member_call(node, group, panel_prefix),
            "scoped_call_expression" => self.handle_scoped_call(node, group, panel_prefix),
            _ => self.scan_children(node, group, panel_prefix),
        }
    }

    fn scan_children(
        &mut self,
        node: Node<'_>,
        group: &mut GroupContext,
        panel_prefix: Option<&Option<String>>,
    ) {
        for part in children(node) {
            self.descend(part, group, panel_prefix);
        }
    }

    fn handle_member_call(
        &mut self,
        node: Node<'_>,
        group: &mut GroupContext,
        panel_prefix: Option<&Option<String>>,
    ) {
        let method = method_name(node, self.source);
        if method.eq_ignore_ascii_case("withRouting") {
            self.handle_with_routing(node, group);
            return;
        }
        if let Some(prefix) = panel_prefix
            && bootstrap::is_panel_chain(node, self.source)
            && (method.eq_ignore_ascii_case("routes")
                || method.eq_ignore_ascii_case("authenticatedRoutes"))
        {
            self.handle_panel_routes(node, group, panel_prefix, prefix);
            return;
        }
        if is_outermost_member_call(node)
            && let Some(scope) = self.namespaces.at(node.start_byte())
            && let Some((root_call, chain)) = unwrap_route_chain(node, self.source, scope)
            && self.handle_route_chain(root_call, &chain, scope, group)
        {
            return;
        }
        self.scan_children(node, group, panel_prefix);
    }

    fn handle_scoped_call(
        &mut self,
        node: Node<'_>,
        group: &mut GroupContext,
        panel_prefix: Option<&Option<String>>,
    ) {
        let Some(scope) = self.namespaces.at(node.start_byte()) else {
            return;
        };
        if !is_laravel_route(node, self.source, scope) {
            self.scan_children(node, group, panel_prefix);
            return;
        }
        if !is_outermost_member_call(node) {
            return;
        }
        let method = method_name(node, self.source);
        if method.eq_ignore_ascii_case("group") {
            self.handle_array_group(node, scope, group);
            return;
        }
        if verbs::is_route_verb(method) {
            self.emit_route_call(node, method, scope, group, &RouteModifiers::default());
        } else {
            self.scan_children(node, group, panel_prefix);
        }
    }

    fn emit_single_route(&mut self, group: &GroupContext, route: PendingRoute<'_>) {
        let mut middleware = group.middleware.clone();
        middleware.extend_from_slice(route.route_middleware);
        let local_prefix = if route.force_unresolved || group.has_unknown_prefix() {
            None
        } else {
            let prefix = group
                .joined_prefix()
                .filter(|prefix| full_url_fits(prefix, route.route_literal));
            if prefix.is_none() {
                self.output.truncate();
            }
            prefix
        };
        let Some(local_prefix) = local_prefix else {
            self.output.emit_php_route(
                route.range,
                &route.raw_literal[..route.raw_literal.floor_char_boundary(MAX_FACT_TEXT_BYTES)],
                Some(route.verb),
                Unresolved,
                route.handler.map(|handler| handler.resolved),
                middleware,
                None,
            );
            return;
        };
        if group.in_panel || group.in_bootstrap_or_then {
            let full_url = normalize_full_url(&local_prefix, route.route_literal);
            let certainty = if route.force_inferred || group.has_any_group() || group.in_panel {
                Inferred
            } else {
                Explicit
            };
            self.output.emit_php_route(
                route.range,
                &full_url,
                Some(route.verb),
                certainty,
                route.handler.map(|handler| handler.resolved),
                middleware,
                None,
            );
            return;
        }
        self.emit_file_claimed_route(group, &local_prefix, middleware, route);
    }

    fn emit_file_claimed_route(
        &mut self,
        group: &GroupContext,
        local_prefix: &str,
        middleware: Vec<String>,
        route: PendingRoute<'_>,
    ) {
        let local_name = if local_prefix.is_empty() {
            route.route_literal.to_owned()
        } else {
            join_laravel(local_prefix, route.route_literal)
        };
        let certainty = if route.force_inferred || group.has_any_group() {
            Inferred
        } else {
            Explicit
        };
        let (handler, relative_string_handler) = route.handler.map_or((None, None), |handler| {
            (Some(handler.resolved), handler.relative)
        });
        self.output.emit_php_route(
            route.range,
            &local_name,
            Some(route.verb),
            certainty,
            handler,
            middleware,
            Some(Box::new(PhpRoute::Laravel {
                path: self.path.to_owned(),
                literal: route.raw_literal.to_owned(),
                relative_string_handler,
            })),
        );
    }
}

fn is_closure(node: Node<'_>) -> bool {
    matches!(node.kind(), "anonymous_function" | "arrow_function")
}

pub(crate) fn join_laravel(prefix: &str, suffix: &str) -> String {
    let left = prefix.trim_matches('/');
    let right = suffix.trim_matches('/');
    match (left.is_empty(), right.is_empty()) {
        (true, true) => String::new(),
        (true, false) => right.to_owned(),
        (false, true) => left.to_owned(),
        (false, false) => format!("{left}/{right}"),
    }
}

pub(crate) fn full_url_fits(prefix: &str, suffix: &str) -> bool {
    let left = prefix.trim_matches('/');
    let right = suffix.trim_matches('/');
    1 + left.len() + right.len() + usize::from(!left.is_empty() && !right.is_empty())
        <= MAX_FACT_TEXT_BYTES
}

pub(crate) fn normalize_full_url(prefix: &str, suffix: &str) -> String {
    let joined = join_laravel(prefix, suffix);
    if joined.is_empty() {
        String::from("/")
    } else {
        format!("/{joined}")
    }
}
