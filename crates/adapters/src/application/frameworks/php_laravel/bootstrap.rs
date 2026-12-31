//! `Application::configure()->withRouting(...)`, Filament `PanelProvider`, and route file claims.

use super::{
    super::{argument, child, children, php, text},
    GroupContext, LaravelScanner, is_closure, normalize_full_url,
};
use crate::application::AppCategory;
use rhumbly_core::Certainty::{Explicit, Unresolved};
use tree_sitter::Node;

pub(crate) struct WithRoutingClaims {
    pub(crate) web_target: Option<String>,
    pub(crate) api_target: Option<String>,
    pub(crate) api_prefix: Option<String>,
    pub(crate) unknown_loader: bool,
}

impl LaravelScanner<'_, '_> {
    pub(super) fn handle_with_routing(&mut self, node: Node<'_>, group: &mut GroupContext) {
        if let Some(object) = node.child_by_field_name("object") {
            self.descend(object, group, None);
        }
        let Some(arguments) = node.child_by_field_name("arguments") else {
            return;
        };
        let opaque_context = group.has_any_group();
        for argument_node in children(arguments) {
            let parameter_name = argument_node
                .child_by_field_name("name")
                .and_then(|name_node| text(name_node, self.source))
                .unwrap_or("");
            let Some(value_node) = argument(argument_node) else {
                continue;
            };
            match parameter_name {
                "health" => self.emit_health_route(argument_node, value_node, opaque_context),
                "then" if is_closure(value_node) => {
                    let mut inner = group.clone();
                    inner.in_bootstrap_or_then = true;
                    if opaque_context {
                        inner.prefixes.push(None);
                    }
                    self.descend_closure(value_node, &mut inner);
                }
                "using" => self.output.truncate(),
                _ => {}
            }
        }
    }

    fn emit_health_route(&mut self, argument: Node<'_>, value: Node<'_>, opaque_context: bool) {
        let Some(literal) = php::literal(value, self.source) else {
            if value.kind() != "null" {
                self.output.truncate();
            }
            return;
        };
        let (path, certainty) = if opaque_context {
            (literal.to_owned(), Unresolved)
        } else {
            (normalize_full_url("", literal), Explicit)
        };
        self.output.emit(
            argument.byte_range(),
            AppCategory::Route,
            &path,
            Some("GET"),
            certainty,
        );
    }

    pub(super) fn handle_panel_routes(
        &mut self,
        node: Node<'_>,
        group: &mut GroupContext,
        panel_prefix: Option<&Option<String>>,
        prefix: &Option<String>,
    ) {
        if let Some(object) = node.child_by_field_name("object") {
            self.descend(object, group, panel_prefix);
        }
        if let Some(arguments) = node.child_by_field_name("arguments")
            && let Some(closure) = children(arguments).filter_map(argument).next()
            && is_closure(closure)
        {
            let mut inner = group.clone();
            inner.in_panel = true;
            inner.prefixes.push(prefix.clone());
            self.descend_closure(closure, &mut inner);
        }
    }
}

pub(crate) fn extract_with_routing_claims(
    call: Node<'_>,
    file_path: &str,
    source: &[u8],
) -> Option<WithRoutingClaims> {
    let arguments = call.child_by_field_name("arguments")?;
    let mut web_target = None;
    let mut api_target = None;
    let mut api_prefix = Some(String::from("api"));
    let mut unknown_loader = false;
    for argument_node in children(arguments) {
        let parameter_name = argument_node
            .child_by_field_name("name")
            .and_then(|name_node| text(name_node, source))
            .unwrap_or("");
        let Some(value_node) = argument(argument_node) else {
            continue;
        };
        match parameter_name {
            "web" | "api" if value_node.kind() != "null" => {
                let target = resolve_route_file_expression(value_node, file_path, source);
                unknown_loader |= target.is_none();
                if parameter_name == "web" {
                    web_target = target;
                } else {
                    api_target = target;
                }
            }
            "apiPrefix" => api_prefix = php::literal(value_node, source).map(str::to_owned),
            "using" => {
                return Some(WithRoutingClaims {
                    web_target: None,
                    api_target: None,
                    api_prefix: None,
                    unknown_loader: true,
                });
            }
            _ => {}
        }
    }
    Some(WithRoutingClaims {
        web_target,
        api_target,
        api_prefix,
        unknown_loader,
    })
}

/// Resolves `base_path('routes/api.php')` or `__DIR__ . '/../routes/api.php'`.
pub(crate) fn resolve_route_file_expression(
    node: Node<'_>,
    file_path: &str,
    source: &[u8],
) -> Option<String> {
    if is_base_path_call(node, source) {
        let mut args = children(node.child_by_field_name("arguments")?).filter_map(argument);
        let suffix = php::literal(args.next()?, source)?;
        if args.next().is_some() || suffix.starts_with('/') {
            return None;
        }
        return normalize_relative_path(&format!("{}/{suffix}", laravel_root(file_path)));
    }
    if node.kind() == "binary_expression" {
        let left = node.child_by_field_name("left")?;
        let right = node.child_by_field_name("right")?;
        let operator = node
            .child_by_field_name("operator")
            .and_then(|operator_node| text(operator_node, source))?;
        if operator == "." && text(left, source) == Some("__DIR__") {
            let suffix = php::literal(right, source)?;
            if !suffix.starts_with('/') {
                return None;
            }
            let directory = file_path.rsplit_once('/').map_or("", |(folder, _)| folder);
            let combined = if directory.is_empty() {
                suffix.to_owned()
            } else {
                format!("{directory}{suffix}")
            };
            return normalize_relative_path(&combined);
        }
    }
    None
}

pub(crate) fn laravel_root(path: &str) -> &str {
    if let Some(root) = route_file_root(path) {
        return root;
    }
    path.match_indices('/')
        .filter(|&(index, _)| matches!(path[..index].rsplit('/').next(), Some("app" | "bootstrap")))
        .map(|(index, _)| path[..index].rsplit_once('/').map_or("", |(root, _)| root))
        .next_back()
        .unwrap_or("")
}

pub(crate) fn route_file_root(path: &str) -> Option<&str> {
    path.rsplit_once("/routes/")
        .map(|(root, _)| root)
        .or_else(|| path.starts_with("routes/").then_some(""))
}

pub(crate) fn is_provider_entry(method: Node<'_>, source: &[u8]) -> bool {
    let name = super::method_name(method, source);
    (name.eq_ignore_ascii_case("boot")
        || name
            .get(..3)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("map")))
        && method
            .parent()
            .and_then(|body| body.parent())
            .is_some_and(|class| {
                class.kind() == "class_declaration"
                    && super::method_name(class, source)
                        .to_ascii_lowercase()
                        .ends_with("provider")
            })
}

fn is_base_path_call(node: Node<'_>, source: &[u8]) -> bool {
    let field = |node: Node<'_>, name| node.child_by_field_name(name).and_then(|n| text(n, source));
    if node.kind() == "function_call_expression" {
        return field(node, "function").is_some_and(|name| {
            name.trim_start_matches('\\')
                .eq_ignore_ascii_case("base_path")
        });
    }
    node.kind() == "member_call_expression"
        && field(node, "name").is_some_and(|name| name.eq_ignore_ascii_case("basePath"))
        && node.child_by_field_name("object").is_some_and(|object| {
            (object.kind() == "member_access_expression"
                && field(object, "object") == Some("$this")
                && field(object, "name") == Some("app"))
                || (object.kind() == "function_call_expression"
                    && field(object, "function") == Some("app")
                    && object
                        .child_by_field_name("arguments")
                        .is_some_and(|args| args.named_child_count() == 0))
        })
}

fn normalize_relative_path(raw_path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for segment in raw_path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

pub(super) fn extends_panel_provider(class_node: Node<'_>, source: &[u8]) -> bool {
    let Some(base_clause) = child(class_node, "base_clause") else {
        return false;
    };
    let Some(name_node) = children(base_clause)
        .find(|part| matches!(part.kind(), "name" | "qualified_name" | "relative_name"))
    else {
        return false;
    };
    text(name_node, source)
        .and_then(|base_name| base_name.rsplit('\\').next())
        .is_some_and(|segment| segment.eq_ignore_ascii_case("PanelProvider"))
}

pub(super) fn extract_panel_prefix(class_node: Node<'_>, source: &[u8]) -> Option<String> {
    let mut methods = children(class_node.child_by_field_name("body")?).filter(|method| {
        method.kind() == "method_declaration"
            && super::method_name(*method, source).eq_ignore_ascii_case("panel")
    });
    let method = methods.next()?;
    if methods.next().is_some() {
        return None;
    }
    let receiver = panel_receiver(method, source)?;
    collect_panel_path(method.child_by_field_name("body")?, source, receiver)
}

fn collect_panel_path(body: Node<'_>, source: &[u8], receiver: &str) -> Option<String> {
    let mut path = None;
    let mut cursor = body.walk();
    let mut next = cursor.goto_first_child();
    while next {
        let node = cursor.node();
        if node.kind() == "member_call_expression"
            && super::method_name(node, source).eq_ignore_ascii_case("path")
            && rooted_at(node, source, receiver)
        {
            if path.is_some() {
                return None;
            }
            let mut args = children(node.child_by_field_name("arguments")?).filter_map(argument);
            path = Some(php::literal(args.next()?, source)?.to_owned());
            if args.next().is_some() {
                return None;
            }
        }
        if !matches!(
            node.kind(),
            "arguments" | "anonymous_function" | "arrow_function" | "class_declaration"
        ) && cursor.goto_first_child()
        {
            continue;
        }
        next = cursor.goto_next_sibling();
        while !next {
            if !cursor.goto_parent() || cursor.node() == body {
                return path;
            }
            next = cursor.goto_next_sibling();
        }
    }
    path
}

pub(super) fn is_panel_chain(node: Node<'_>, source: &[u8]) -> bool {
    let mut current = node;
    while let Some(parent) = current.parent() {
        if parent.kind() == "method_declaration" {
            return panel_receiver(parent, source)
                .is_some_and(|receiver| rooted_at(node, source, receiver));
        }
        if matches!(
            parent.kind(),
            "arguments" | "anonymous_function" | "arrow_function"
        ) {
            return false;
        }
        current = parent;
    }
    false
}

pub(super) fn panel_receiver<'a>(method: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    if !super::method_name(method, source).eq_ignore_ascii_case("panel") {
        return None;
    }
    let parameter = children(method.child_by_field_name("parameters")?).next()?;
    text(parameter.child_by_field_name("name")?, source)
}

fn rooted_at(mut node: Node<'_>, source: &[u8], receiver: &str) -> bool {
    for _ in 0..=crate::application::AppLimits::default().max_depth {
        if node.kind() != "member_call_expression" {
            return node.kind() == "variable_name" && text(node, source) == Some(receiver);
        }
        let Some(object) = node.child_by_field_name("object") else {
            return false;
        };
        node = object;
    }
    false
}
