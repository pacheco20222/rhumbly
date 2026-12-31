//! Syntactic groups and enclosing callbacks for Laravel file claims.

use crate::{
    application::frameworks::{
        argument, children,
        php_laravel::{
            GroupContext, ProviderCalls, apply_chain_modifier, apply_group_array, is_laravel_route,
            is_provider_entry, is_route_group, method_name, unwrap_route_chain,
        },
        text,
    },
    php_names::Scope,
};
use tree_sitter::Node;

pub(super) struct RouteGroup<'tree> {
    pub(super) target: Node<'tree>,
    pub(super) attributes: Option<Node<'tree>>,
    pub(super) modifiers: Vec<Node<'tree>>,
}

impl<'tree> RouteGroup<'tree> {
    pub(super) fn read(call: Node<'tree>, source: &[u8], scope: &Scope) -> Option<Self> {
        let mut args = children(call.child_by_field_name("arguments")?).filter_map(argument);
        let first = args.next()?;
        let (attributes, target, mut modifiers) =
            if call.kind() == "scoped_call_expression" && is_laravel_route(call, source, scope) {
                let (attributes, target) = args
                    .next()
                    .map_or((None, first), |target| (Some(first), target));
                (attributes, target, Vec::new())
            } else {
                let (root, mut chain) = unwrap_route_chain(call, source, scope)?;
                chain.pop();
                chain.insert(0, root);
                (None, first, chain)
            };
        let mut current = call;
        while let Some(parent) = current.parent().filter(|parent| {
            parent.kind() == "member_call_expression"
                && parent.child_by_field_name("object") == Some(current)
        }) {
            modifiers.push(parent);
            if modifiers.len() >= 64 {
                return None;
            }
            current = parent;
        }
        Some(Self {
            target,
            attributes,
            modifiers,
        })
    }

    pub(super) fn apply(&self, source: &[u8], scope: &Scope, context: &mut GroupContext) {
        if let Some(attributes) = self.attributes {
            if attributes.kind() == "array_creation_expression" {
                apply_group_array(attributes, source, scope, context);
            } else {
                context.prefixes.push(None);
            }
        }
        for &modifier in &self.modifiers {
            apply_chain_modifier(
                modifier,
                method_name(modifier, source),
                source,
                scope,
                context,
            );
        }
    }
}

pub(super) struct EnclosingGroups<'tree> {
    pub(super) groups: Vec<RouteGroup<'tree>>,
    pub(super) understood: bool,
    pub(super) opaque_group: bool,
}

pub(super) fn enclosing_groups<'tree>(
    node: Node<'tree>,
    source: &[u8],
    scope: &Scope,
    provider_calls: &ProviderCalls,
) -> EnclosingGroups<'tree> {
    let mut groups = Vec::new();
    let mut understood = true;
    let mut opaque_group = false;
    let mut current = node;
    while let Some(parent) = current.parent() {
        if is_closure(current) {
            if let Some((arg, call)) = closure_call(current) {
                let method = method_name(call, source);
                if method.eq_ignore_ascii_case("group")
                    && let Some(group) = RouteGroup::read(call, source, scope)
                    && group.target == current
                {
                    groups.push(group);
                } else if !(method.eq_ignore_ascii_case("routes")
                    && call
                        .child_by_field_name("object")
                        .and_then(|object| text(object, source))
                        == Some("$this")
                    || method.eq_ignore_ascii_case("withRouting")
                        && argument_name(arg, source) == Some("then"))
                {
                    understood = false;
                    opaque_group |= is_route_group(call, source, scope);
                }
            } else {
                understood = false;
            }
        } else if current.kind() == "function_definition"
            || current.kind() == "method_declaration"
                && (!is_provider_entry(current, source)
                    || provider_calls.is_opaque(current, source))
        {
            understood = false;
        }
        current = parent;
    }
    groups.reverse();
    EnclosingGroups {
        groups,
        understood,
        opaque_group,
    }
}

fn closure_call(node: Node<'_>) -> Option<(Node<'_>, Node<'_>)> {
    let arg = node.parent().filter(|parent| parent.kind() == "argument")?;
    let args = arg.parent().filter(|parent| parent.kind() == "arguments")?;
    Some((arg, args.parent()?))
}

pub(super) fn is_closure(node: Node<'_>) -> bool {
    matches!(node.kind(), "anonymous_function" | "arrow_function")
}

pub(super) fn argument_name<'a>(node: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    text(node.child_by_field_name("name")?, source)
}
