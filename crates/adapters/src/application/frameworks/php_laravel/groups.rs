//! Laravel `Route` group contexts, fluent modifier chains, and array group attributes.

use super::{
    super::{argument, children, php, text},
    LaravelScanner,
    handlers::{
        HandlerName, collect_middleware_arguments, collect_middleware_node, resolve_class_reference,
    },
    is_closure,
    modifiers::RouteModifiers,
    resolve_route_file_expression, verbs,
};
use crate::{application::MAX_FACT_TEXT_BYTES, php_names::Scope};
use tree_sitter::Node;

#[derive(Clone, Default)]
pub(crate) struct GroupContext {
    pub(crate) prefixes: Vec<Option<String>>,
    pub(crate) middleware: Vec<String>,
    pub(super) controller: Option<HandlerName>,
    pub(crate) namespace: String,
    pub(super) in_panel: bool,
    pub(super) in_bootstrap_or_then: bool,
}

impl GroupContext {
    fn apply_namespace(&mut self, namespace: Option<&str>) {
        if let Some(namespace) = namespace {
            self.namespace = if namespace.starts_with('\\') {
                namespace.trim_end_matches('\\').to_owned()
            } else {
                crate::php_names::qualify(&self.namespace, namespace.trim_end_matches('\\'))
            };
            // Nested groups add up; past the fact limit the routes are unresolved.
            if self.namespace.len() > MAX_FACT_TEXT_BYTES {
                self.namespace.clear();
                self.prefixes.push(None);
            }
        } else {
            self.prefixes.push(None);
        }
    }

    pub(crate) fn has_unknown_prefix(&self) -> bool {
        self.prefixes.iter().any(Option::is_none)
    }

    pub(super) fn has_any_group(&self) -> bool {
        !self.prefixes.is_empty()
    }

    pub(crate) fn joined_prefix(&self) -> Option<String> {
        let mut combined = String::new();
        for part in &self.prefixes {
            let segment = part.as_deref()?.trim_matches('/');
            if segment.is_empty() {
                continue;
            }
            let separator = !combined.is_empty();
            if combined.len() + usize::from(separator) + segment.len() >= MAX_FACT_TEXT_BYTES {
                return None;
            }
            if separator {
                combined.push('/');
            }
            combined.push_str(segment);
        }
        Some(combined)
    }
}

impl LaravelScanner<'_, '_> {
    pub(super) fn handle_route_chain<'a>(
        &mut self,
        root_call: Node<'a>,
        chain: &[Node<'a>],
        scope: &Scope,
        group: &GroupContext,
    ) -> bool {
        let root_method = method_name(root_call, self.source);
        if root_method.eq_ignore_ascii_case("group") {
            self.handle_group_chain(root_call, chain.iter().copied(), true, scope, group);
            return true;
        }
        if let Some(&group_call) = chain
            .iter()
            .find(|&&call| method_name(call, self.source).eq_ignore_ascii_case("group"))
        {
            let modifiers = std::iter::once(root_call)
                .chain(chain.iter().copied().filter(|&call| call != group_call));
            self.handle_group_chain(group_call, modifiers, false, scope, group);
            return true;
        }
        if verbs::is_route_verb(root_method) {
            let mut inner = group.clone();
            for &call in chain
                .iter()
                .filter(|&&call| method_name(call, self.source).eq_ignore_ascii_case("prefix"))
            {
                self.apply_modifier(call, scope, &mut inner);
            }
            let modifiers = RouteModifiers::from_chain(chain, self.source);
            self.emit_route_call(root_call, root_method, scope, &inner, &modifiers);
            return true;
        }
        if let Some(index) = chain
            .iter()
            .position(|&call| verbs::is_route_verb(method_name(call, self.source)))
        {
            let mut inner = group.clone();
            self.apply_modifier(root_call, scope, &mut inner);
            for &call in &chain[..index] {
                self.apply_modifier(call, scope, &mut inner);
            }
            let call = chain[index];
            let modifiers = RouteModifiers::from_chain(&chain[index + 1..], self.source);
            self.emit_route_call(
                call,
                method_name(call, self.source),
                scope,
                &inner,
                &modifiers,
            );
            return true;
        }
        false
    }

    fn apply_modifier(&mut self, call: Node<'_>, scope: &Scope, group: &mut GroupContext) {
        if apply_chain_modifier(
            call,
            method_name(call, self.source),
            self.source,
            scope,
            group,
        ) {
            self.output.truncate();
        }
    }

    fn handle_group_chain<'a>(
        &mut self,
        group_call: Node<'a>,
        modifiers: impl Iterator<Item = Node<'a>>,
        static_group: bool,
        scope: &Scope,
        group: &GroupContext,
    ) {
        let Some(arguments) = group_call.child_by_field_name("arguments") else {
            return;
        };
        let mut args = children(arguments).filter_map(argument);
        let Some(first) = args.next() else { return };
        let mut inner = group.clone();
        let closure = if static_group {
            args.next().map_or(first, |closure| {
                self.apply_attributes(first, scope, &mut inner);
                closure
            })
        } else {
            first
        };
        for modifier in modifiers {
            self.apply_modifier(modifier, scope, &mut inner);
        }
        if is_closure(closure) {
            self.descend_closure(closure, &mut inner);
        } else if resolve_route_file_expression(closure, self.path, self.source).is_none() {
            self.output.truncate();
        }
    }

    pub(super) fn handle_array_group(
        &mut self,
        node: Node<'_>,
        scope: &Scope,
        group: &GroupContext,
    ) {
        self.handle_group_chain(node, std::iter::empty(), true, scope, group);
    }

    fn apply_attributes(&mut self, attributes: Node<'_>, scope: &Scope, inner: &mut GroupContext) {
        if attributes.kind() != "array_creation_expression" {
            inner.prefixes.push(None);
        } else if apply_group_array(attributes, self.source, scope, inner) {
            self.output.truncate();
        }
    }
}

pub(crate) fn apply_chain_modifier(
    call: Node<'_>,
    method: &str,
    source: &[u8],
    scope: &Scope,
    group: &mut GroupContext,
) -> bool {
    let Some(arguments) = call.child_by_field_name("arguments") else {
        return false;
    };
    let first_argument = children(arguments).filter_map(argument).next();
    match method.to_ascii_lowercase().as_str() {
        "prefix" => group.prefixes.push(
            first_argument
                .and_then(|node| php::literal(node, source))
                .map(str::to_owned),
        ),
        "middleware" => {
            let scan = collect_middleware_arguments(call, source, &mut group.middleware);
            if scan.unknown {
                group.prefixes.push(None);
            }
            return scan.truncated;
        }
        "controller" => {
            group.controller =
                first_argument.and_then(|node| resolve_class_reference(node, source, scope));
            if group.controller.is_none() {
                group.prefixes.push(None);
            }
        }
        "namespace" => {
            group.apply_namespace(first_argument.and_then(|node| php::literal(node, source)))
        }
        "name" | "domain" | "as" => {
            if first_argument
                .and_then(|node| php::literal(node, source))
                .is_none()
            {
                group.prefixes.push(None);
            }
        }
        "where" | "wherenumber" | "wherealpha" | "wherealphanumeric" | "whereuuid"
        | "whereulid" | "wherein" => {}
        _ => group.prefixes.push(None),
    }
    false
}

pub(crate) fn apply_group_array(
    array: Node<'_>,
    source: &[u8],
    scope: &Scope,
    group: &mut GroupContext,
) -> bool {
    let mut truncated = false;
    for element in children(array) {
        if element.kind() != "array_element_initializer" {
            group.prefixes.push(None);
            continue;
        }
        let mut parts = children(element);
        let (Some(key_node), Some(value_node)) = (parts.next(), parts.next()) else {
            group.prefixes.push(None);
            continue;
        };
        match php::literal(key_node, source) {
            Some("prefix") => group
                .prefixes
                .push(php::literal(value_node, source).map(str::to_owned)),
            Some("middleware") => {
                let scan = collect_middleware_node(value_node, source, &mut group.middleware);
                truncated |= scan.truncated;
                if scan.unknown {
                    group.prefixes.push(None);
                }
            }
            Some("controller") => {
                if let Some(class_name) = resolve_class_reference(value_node, source, scope) {
                    group.controller = Some(class_name);
                } else {
                    group.prefixes.push(None);
                }
            }
            Some("namespace") => group.apply_namespace(php::literal(value_node, source)),
            Some("as" | "domain" | "name") if php::literal(value_node, source).is_some() => {}
            Some("where") if value_node.kind() == "array_creation_expression" => {}
            _ => group.prefixes.push(None),
        }
    }
    if truncated {
        group.prefixes.push(None);
    }
    truncated
}

pub(crate) fn is_route_group(node: Node<'_>, source: &[u8], scope: &Scope) -> bool {
    method_name(node, source).eq_ignore_ascii_case("group")
        && match node.kind() {
            "scoped_call_expression" => is_laravel_route(node, source, scope),
            "member_call_expression" => unwrap_route_chain(node, source, scope).is_some(),
            _ => false,
        }
}

pub(crate) fn is_laravel_route(node: Node<'_>, source: &[u8], scope: &Scope) -> bool {
    let Some(raw_scope) = node
        .child_by_field_name("scope")
        .and_then(|scope_node| text(scope_node, source))
    else {
        return false;
    };
    let resolved = scope.resolve(raw_scope);
    resolved.eq_ignore_ascii_case("Route")
        || resolved.eq_ignore_ascii_case("Illuminate\\Support\\Facades\\Route")
}

pub(crate) fn is_outermost_member_call(node: Node<'_>) -> bool {
    !node.parent().is_some_and(|parent| {
        parent.kind() == "member_call_expression"
            && parent.child_by_field_name("object") == Some(node)
    })
}

pub(crate) fn unwrap_route_chain<'a>(
    node: Node<'a>,
    source: &[u8],
    scope: &Scope,
) -> Option<(Node<'a>, Vec<Node<'a>>)> {
    const MAX_CHAIN_STEPS: usize = 64;
    let mut chain = Vec::new();
    let mut current = node;
    while current.kind() == "member_call_expression" {
        if chain.len() >= MAX_CHAIN_STEPS {
            return None;
        }
        chain.push(current);
        current = current.child_by_field_name("object")?;
    }
    if current.kind() == "scoped_call_expression" && is_laravel_route(current, source, scope) {
        chain.reverse();
        return Some((current, chain));
    }
    None
}

pub(crate) fn method_name<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    node.child_by_field_name("name")
        .and_then(|name_node| text(name_node, source))
        .unwrap_or("")
}
