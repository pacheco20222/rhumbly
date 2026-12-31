//! Same-class calls that can run provider methods under an unknown route prefix.

use super::{is_closure, is_route_group, method_name};
use crate::{
    application::frameworks::{
        children,
        php_relevance::{contains, contains_ignoring_case},
        text,
    },
    php_names::Namespaces,
};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

type Method = (usize, String);

#[derive(Default)]
pub(crate) struct ProviderCalls {
    opaque: HashSet<Method>,
}

impl ProviderCalls {
    pub(crate) fn read(
        root: Node<'_>,
        source: &[u8],
        namespaces: &Namespaces,
        max_depth: usize,
        mut active: impl FnMut() -> bool,
    ) -> Option<Self> {
        let mut calls = Self::default();
        if !contains(source, b"$this") || !contains_ignoring_case(source, b"provider") {
            return Some(calls);
        }
        let mut edges = HashMap::<Method, Vec<Method>>::new();
        let mut stack = vec![(root, 0)];
        while let Some((node, depth)) = stack.pop() {
            if !active() || depth >= max_depth && node.named_child_count() > 0 {
                return None;
            }
            if let Some((target, caller)) = provider_call(node, source, namespaces) {
                if let Some(caller) = caller {
                    edges.entry(caller).or_default().push(target);
                } else {
                    calls.opaque.insert(target);
                }
            }
            stack.extend(children(node).map(|child| (child, depth + 1)));
        }
        let mut pending: Vec<_> = calls.opaque.iter().cloned().collect();
        while let Some(method) = pending.pop() {
            if !active() {
                return None;
            }
            if let Some(targets) = edges.remove(&method) {
                for target in targets {
                    if calls.opaque.insert(target.clone()) {
                        pending.push(target);
                    }
                }
            }
        }
        Some(calls)
    }

    pub(crate) fn is_opaque(&self, method: Node<'_>, source: &[u8]) -> bool {
        method
            .parent()
            .and_then(|body| body.parent())
            .is_some_and(|class| self.opaque.contains(&method_key(class, method, source)))
    }
}

fn provider_call(
    node: Node<'_>,
    source: &[u8],
    namespaces: &Namespaces,
) -> Option<(Method, Option<Method>)> {
    if node.kind() != "member_call_expression"
        || node
            .child_by_field_name("object")
            .and_then(|object| text(object, source))
            != Some("$this")
        || node.child_by_field_name("name")?.kind() != "name"
    {
        return None;
    }
    let mut opaque = false;
    let mut method = None;
    let mut current = node;
    while let Some(parent) = current.parent() {
        match parent.kind() {
            "class_declaration" => {
                let caller = method
                    .filter(|_| !opaque)
                    .map(|method| method_key(parent, method, source));
                return Some((method_key(parent, node, source), caller));
            }
            "anonymous_class" | "trait_declaration" => return None,
            "method_declaration" => method = Some(parent),
            _ if method.is_none() => {
                opaque |= is_closure(parent) && !is_routes_callback(parent, source)
                    || namespaces
                        .at(parent.start_byte())
                        .is_some_and(|scope| is_route_group(parent, source, scope));
            }
            _ => {}
        }
        current = parent;
    }
    None
}

/// The closure given to `$this->routes(...)` adds no prefix.
fn is_routes_callback(closure: Node<'_>, source: &[u8]) -> bool {
    closure
        .parent()
        .and_then(|argument| argument.parent())
        .and_then(|arguments| arguments.parent())
        .is_some_and(|call| {
            call.kind() == "member_call_expression"
                && call
                    .child_by_field_name("object")
                    .and_then(|object| text(object, source))
                    == Some("$this")
                && method_name(call, source).eq_ignore_ascii_case("routes")
        })
}

fn method_key(class: Node<'_>, method: Node<'_>, source: &[u8]) -> Method {
    (class.id(), method_name(method, source).to_ascii_lowercase())
}
