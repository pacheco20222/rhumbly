//! Cross-file Laravel routing declarations (`withRouting(...)` and `RouteServiceProvider`).

use super::super::{
    frameworks::{
        argument, children,
        php_laravel::{
            GroupContext, ProviderCalls, extract_with_routing_claims, laravel_root, method_name,
            resolve_route_file_expression, route_file_root,
        },
        php_relevance::contains,
        text,
    },
    routes::PrefixSource,
};
mod groups;
mod includes;

use super::ScopeAllowance;
use crate::{Language, php_names::Namespaces};
use groups::{RouteGroup, argument_name, enclosing_groups, is_closure};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    time::Instant,
};
use tree_sitter::Node;

/// How a routes file was claimed by `bootstrap/app.php` or a `RouteServiceProvider`.
#[derive(Clone, Debug)]
pub(crate) enum LaravelClaim {
    Known {
        prefix: String,
        middleware: Vec<String>,
        namespace: String,
        root: String,
        source: PrefixSource,
    },
    Ambiguous,
    Limited,
}

#[derive(Default)]
pub(crate) struct LaravelRouting {
    pub(crate) claims: HashMap<String, LaravelClaim>,
    pub(crate) custom_roots: HashSet<String>,
    pub(crate) unknown_roots: HashSet<String>,
    pub(crate) included_route_directories: HashSet<String>,
}

struct RoutingFile<'a> {
    file_index: usize,
    path: &'a str,
    source: &'a [u8],
    namespaces: &'a Namespaces,
    provider_calls: ProviderCalls,
}

impl LaravelRouting {
    pub(crate) fn may_declare_routing(source: &[u8]) -> bool {
        contains(source, b"withRouting")
            || [
                b"group".as_slice(),
                b"require",
                b"include",
                b"loadRoutesFrom",
            ]
            .into_iter()
            .any(|word| {
                super::super::frameworks::php_relevance::contains_ignoring_case(source, word)
            })
    }

    pub(crate) fn scan_file(
        &mut self,
        file_index: usize,
        path: &str,
        source: &[u8],
        deadline: Instant,
    ) -> bool {
        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        let Ok(tree) = crate::parse(Language::Php, source, now, remaining) else {
            return false;
        };
        let root = tree.root_node();
        let mut allowance = ScopeAllowance {
            deadline,
            complete: true,
        };
        let namespaces = Namespaces::read(root, source, &mut allowance);
        if !allowance.complete {
            return false;
        }
        let Some(provider_calls) = ProviderCalls::read(
            root,
            source,
            &namespaces,
            super::super::AppLimits::default().max_depth,
            || Instant::now() < deadline,
        ) else {
            return false;
        };
        let file = RoutingFile {
            file_index,
            path,
            source,
            namespaces: &namespaces,
            provider_calls,
        };
        self.walk(root, &file, deadline)
    }

    fn walk(&mut self, root: Node<'_>, file: &RoutingFile<'_>, deadline: Instant) -> bool {
        let max_depth = super::super::AppLimits::default().max_depth;
        let mut complete = true;
        let mut stack = vec![(root, 0usize)];
        while let Some((node, depth)) = stack.pop() {
            if Instant::now() >= deadline {
                return false;
            }
            if node.kind() == "argument"
                && argument_name(node, file.source) == Some("using")
                && node
                    .parent()
                    .and_then(|args| args.parent())
                    .is_some_and(|call| {
                        method_name(call, file.source).eq_ignore_ascii_case("withRouting")
                    })
            {
                continue;
            }
            self.scan_declaration(node, file);
            if depth >= max_depth {
                complete &= node.named_child_count() == 0;
                continue;
            }
            let parts: Vec<_> = children(node).collect();
            for child in parts.into_iter().rev() {
                stack.push((child, depth + 1));
            }
        }
        complete
    }

    fn scan_declaration(&mut self, node: Node<'_>, file: &RoutingFile<'_>) {
        let method = method_name(node, file.source);
        if node.kind() == "member_call_expression" && method.eq_ignore_ascii_case("withRouting") {
            self.scan_with_routing(node, file);
        } else if method.eq_ignore_ascii_case("group") {
            if let Some(scope) = file.namespaces.at(node.start_byte()) {
                if let Some(group) = RouteGroup::read(node, file.source, scope) {
                    if !is_closure(group.target) {
                        self.scan_load(node, group.target, Some(group), file);
                    }
                } else if node.kind() == "member_call_expression"
                    && let Some(target) = node
                        .child_by_field_name("arguments")
                        .and_then(|args| children(args).filter_map(argument).last())
                    && resolve_route_file_expression(target, file.path, file.source)
                        .is_some_and(|path| route_file_root(&path).is_some())
                {
                    self.scan_load(
                        node,
                        target,
                        Some(RouteGroup {
                            target,
                            attributes: None,
                            modifiers: vec![node],
                        }),
                        file,
                    );
                }
            }
        } else if node.kind() == "member_call_expression"
            && method.eq_ignore_ascii_case("loadRoutesFrom")
            && node
                .child_by_field_name("object")
                .and_then(|object| text(object, file.source))
                == Some("$this")
            && let Some(target) = node
                .child_by_field_name("arguments")
                .and_then(|args| children(args).find_map(argument))
        {
            self.scan_load(node, target, None, file);
        } else if matches!(
            node.kind(),
            "require_expression"
                | "require_once_expression"
                | "include_expression"
                | "include_once_expression"
        ) && let Some(target) = children(node).next()
        {
            self.scan_load(node, target, None, file);
        }
    }

    fn scan_load(
        &mut self,
        node: Node<'_>,
        target: Node<'_>,
        own_group: Option<RouteGroup<'_>>,
        file: &RoutingFile<'_>,
    ) {
        let Some(scope) = file.namespaces.at(node.start_byte()) else {
            return;
        };
        let mut enclosing = enclosing_groups(node, file.source, scope, &file.provider_calls);
        let grouped = own_group.is_some() || !enclosing.groups.is_empty() || enclosing.opaque_group;
        let from_route_file = route_file_root(file.path).is_some();
        let provider_loader = method_name(node, file.source).eq_ignore_ascii_case("loadRoutesFrom");
        let path = resolve_route_file_expression(target, file.path, file.source);
        let root = laravel_root(file.path);
        if !grouped && !provider_loader {
            if let Some(directory) = includes::route_glob_directory(node, target, file) {
                self.included_route_directories.insert(directory);
            }
            if path.as_deref().and_then(route_file_root).is_none() {
                return;
            }
        } else if !from_route_file && !provider_loader {
            self.custom_roots.insert(root.to_owned());
        }
        let Some(path) = path else {
            self.custom_roots.insert(root.to_owned());
            self.unknown_roots.insert(root.to_owned());
            return;
        };
        let mut context = GroupContext::default();
        // The loading file can itself be mounted under another prefix.
        if !enclosing.understood || from_route_file {
            context.prefixes.push(None);
        }
        enclosing.groups.extend(own_group);
        for group in enclosing.groups {
            group.apply(file.source, scope, &mut context);
        }
        self.record_claim(path, context, file, node.byte_range());
    }

    fn scan_with_routing(&mut self, call: Node<'_>, file: &RoutingFile<'_>) {
        let Some(claims) = extract_with_routing_claims(call, file.path, file.source) else {
            return;
        };
        let root = laravel_root(file.path);
        self.custom_roots.insert(root.to_owned());
        if claims.unknown_loader {
            self.unknown_roots.insert(root.to_owned());
        }
        let opaque_context = route_file_root(file.path).is_some()
            || file.namespaces.at(call.start_byte()).is_none_or(|scope| {
                let enclosing = enclosing_groups(call, file.source, scope, &file.provider_calls);
                !enclosing.understood || !enclosing.groups.is_empty()
            });
        let mut context = GroupContext::default();
        if opaque_context {
            context.prefixes.push(None);
        }
        let span = call.byte_range();
        if let Some(target) = claims.web_target {
            self.record_claim(target, context.clone(), file, span.clone());
        }
        if let Some(target) = claims.api_target {
            context.prefixes.push(claims.api_prefix);
            self.record_claim(target, context, file, span);
        }
    }

    fn record_claim(
        &mut self,
        target: String,
        context: GroupContext,
        file: &RoutingFile<'_>,
        span: Range<usize>,
    ) {
        let next = match context.joined_prefix() {
            Some(prefix) => LaravelClaim::Known {
                prefix,
                middleware: context.middleware,
                namespace: context.namespace,
                root: laravel_root(file.path).to_owned(),
                source: PrefixSource {
                    file: file.file_index,
                    span,
                },
            },
            None if context.has_unknown_prefix() => LaravelClaim::Ambiguous,
            None => LaravelClaim::Limited,
        };
        self.claims
            .entry(target)
            .and_modify(|existing| match (existing.clone(), &next) {
                (
                    LaravelClaim::Known {
                        prefix: existing_prefix,
                        middleware: existing_middleware,
                        namespace: existing_namespace,
                        root: existing_root,
                        ..
                    },
                    LaravelClaim::Known {
                        prefix: next_prefix,
                        middleware: next_middleware,
                        namespace: next_namespace,
                        root: next_root,
                        ..
                    },
                ) if existing_prefix == *next_prefix
                    && existing_middleware == *next_middleware
                    && existing_namespace == *next_namespace
                    && existing_root == *next_root => {}
                (LaravelClaim::Limited, _) | (_, LaravelClaim::Limited) => {
                    *existing = LaravelClaim::Limited
                }
                _ => *existing = LaravelClaim::Ambiguous,
            })
            .or_insert(next);
    }
}
