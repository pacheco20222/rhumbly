//! Modifiers attached directly to a Laravel route declaration.

use super::{
    super::{argument, children, php},
    groups::method_name,
    handlers::collect_middleware_arguments,
};
use tree_sitter::Node;

#[derive(Default)]
pub(super) struct RouteModifiers {
    pub(super) middleware: Vec<String>,
    pub(super) middleware_unknown: bool,
    pub(super) truncated: bool,
    pub(super) only: Option<Option<Vec<String>>>,
    pub(super) except: Option<Option<Vec<String>>>,
    pub(super) parameters: std::collections::HashMap<String, String>,
    pub(super) parameters_unknown: bool,
    pub(super) parameters_limited: bool,
    pub(super) shallow: Option<bool>,
    pub(super) shallow_unknown: bool,
    pub(super) scoped: bool,
    pub(super) member_unresolved: bool,
    pub(super) creatable: bool,
    pub(super) destroyable: bool,
    pub(super) unknown_resource_modifier: bool,
}

impl RouteModifiers {
    pub(super) fn from_chain(chain: &[Node<'_>], source: &[u8]) -> Self {
        let mut modifiers = Self::default();
        for &call in chain {
            modifiers.apply_step(call, source);
        }
        modifiers
    }

    fn apply_step(&mut self, call: Node<'_>, source: &[u8]) {
        let step = method_name(call, source).to_ascii_lowercase();
        let args: Vec<_> = call
            .child_by_field_name("arguments")
            .map(|a| children(a).filter_map(argument).collect())
            .unwrap_or_default();
        match step.as_str() {
            "middleware" => {
                let scan = collect_middleware_arguments(call, source, &mut self.middleware);
                self.middleware_unknown |= scan.unknown;
                self.truncated |= scan.truncated;
            }
            "only" => self.only = Some(collect_string_arguments_exact(&args, source)),
            "except" => self.except = Some(collect_string_arguments_exact(&args, source)),
            "parameters" => match args.as_slice() {
                [arg] => match super::resources::parse_parameters_array(
                    *arg,
                    source,
                    &mut self.parameters,
                ) {
                    Ok(known) => self.parameters_unknown |= !known,
                    Err(()) => self.parameters_limited = true,
                },
                _ => self.parameters_unknown = true,
            },
            "parameter" => {
                if let [first, second] = args.as_slice()
                    && let (Some(k), Some(v)) =
                        (php::literal(*first, source), php::literal(*second, source))
                {
                    self.parameters_limited |=
                        super::resources::insert_parameter(&mut self.parameters, k, v).is_err();
                } else {
                    self.parameters_unknown = true;
                }
            }
            "shallow" => match args.as_slice() {
                [] => self.shallow = Some(true),
                [arg] => match super::resources::parse_bool_literal(*arg, source) {
                    Some(flag) => self.shallow = Some(flag),
                    None => self.shallow_unknown = true,
                },
                _ => self.shallow_unknown = true,
            },
            "scoped" => self.scoped = true,
            "singleton" => self.member_unresolved = true,
            "creatable" => self.creatable = true,
            "destroyable" => self.destroyable = true,
            "withoutmiddleware" | "names" | "name" | "where" | "wherenumber" | "wherealpha"
            | "wherealphanumeric" | "whereuuid" | "whereulid" | "wherein" | "missing"
            | "withtrashed" | "defaults" | "domain" | "prefix" => {}
            _ => self.unknown_resource_modifier = true,
        }
    }
}

fn collect_string_arguments_exact(args: &[Node<'_>], source: &[u8]) -> Option<Vec<String>> {
    if args.is_empty() {
        return None;
    }
    let mut items = Vec::new();
    for &arg in args {
        items.extend(collect_string_list_exact(arg, source)?);
    }
    Some(items)
}

pub(super) fn collect_string_list_exact(root: Node<'_>, source: &[u8]) -> Option<Vec<String>> {
    const MAX_LIST_DEPTH: usize = 64;
    let mut items = Vec::new();
    let mut stack = vec![(root, 0usize)];
    while let Some((node, depth)) = stack.pop() {
        if let Some(literal) = php::literal(node, source) {
            items.push(literal.to_owned());
        } else if node.kind() == "array_creation_expression" && depth < MAX_LIST_DEPTH {
            let mut values = Vec::new();
            for el in children(node) {
                if el.kind() != "array_element_initializer" {
                    return None;
                }
                values.push(children(el).last()?);
            }
            for value_node in values.into_iter().rev() {
                stack.push((value_node, depth + 1));
            }
        } else {
            return None;
        }
    }
    Some(items)
}
