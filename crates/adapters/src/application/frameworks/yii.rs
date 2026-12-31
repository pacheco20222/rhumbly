//! Yii 1.1 controller route extraction (`action*` methods and `actions()` map entries).

use super::{
    AdapterDescriptor, AppAdapter, AppExtraction, AppLimits, Emitter, child, children, extract,
    php, php_relevance, readable, text,
};
use crate::{
    Language,
    application::{
        YII_ADAPTER_ID,
        php_routes::{PhpRoute, is_yii_controller_path},
    },
    php_names::{Namespaces, Scope},
};
use rhumbly_core::Certainty::Inferred;
use std::ops::Range;
use tree_sitter::Node;

pub(crate) struct Yii;

struct ControllerScan<'a> {
    source: &'a [u8],
    path: &'a str,
    controller_id: &'a str,
    base_class: String,
    scope: &'a Scope,
}

impl AppAdapter for Yii {
    fn descriptor(&self) -> AdapterDescriptor {
        AdapterDescriptor {
            id: YII_ADAPTER_ID,
            constructs: &["Yii 1.1 controller action methods and literal actions() entries"],
        }
    }

    fn categories(&self) -> &'static [crate::application::AppCategory] {
        &[crate::application::AppCategory::Route]
    }

    fn supports(&self, path: &str) -> bool {
        is_yii_controller_path(path)
    }

    fn extract(&self, path: &str, source: &[u8], limits: AppLimits) -> AppExtraction {
        if !is_yii_controller_path(path) {
            return AppExtraction::default();
        }
        if readable(source, limits) && !php_relevance::yii(source) {
            return AppExtraction::default();
        }
        let Some((expected_stem, controller_id)) = controller_identity(path) else {
            return AppExtraction::default();
        };
        let mut namespaces = Namespaces::default();
        extract(
            YII_ADAPTER_ID,
            Language::Php,
            source,
            limits,
            |node, bytes, output| match node.kind() {
                "program" => namespaces = Namespaces::read(node, bytes, output),
                "class_declaration" => {
                    if let Some(scope) = namespaces.at(node.start_byte()) {
                        scan_controller(
                            node,
                            bytes,
                            path,
                            expected_stem,
                            &controller_id,
                            scope,
                            output,
                        );
                    }
                }
                _ => {}
            },
        )
    }
}

fn controller_identity(path: &str) -> Option<(&str, String)> {
    let parts: Vec<&str> = path.split('/').collect();
    let controller_index = parts
        .iter()
        .rposition(|segment| *segment == "controllers")?;
    let file_name = *parts.last()?;
    let stem = file_name.strip_suffix(".php")?;
    let raw_name = stem.strip_suffix("Controller")?;
    if raw_name.is_empty() {
        return None;
    }
    let mut id_parts: Vec<String> = parts[controller_index + 1..parts.len() - 1]
        .iter()
        .map(|segment| (*segment).to_owned())
        .collect();
    id_parts.push(lower_first(raw_name));
    Some((stem, id_parts.join("/")))
}

fn scan_controller(
    node: Node<'_>,
    source: &[u8],
    path: &str,
    expected_stem: &str,
    controller_id: &str,
    scope: &Scope,
    output: &mut Emitter,
) {
    if is_abstract_class(node) {
        return;
    }
    let Some(class_name) = node
        .child_by_field_name("name")
        .and_then(|name| text(name, source))
    else {
        return;
    };
    if !class_name.eq_ignore_ascii_case(expected_stem) {
        return;
    }
    let (Some(base_class), Some(body)) = (
        base_class_name(node, source),
        node.child_by_field_name("body"),
    ) else {
        return;
    };
    let qualified_class = crate::php_names::qualify(&scope.namespace, class_name);
    let scan = ControllerScan {
        source,
        path,
        controller_id,
        base_class: scope.resolve(base_class),
        scope,
    };
    for member in children(body) {
        if member.kind() == "method_declaration" {
            scan.scan_method(member, &qualified_class, output);
        }
    }
}

impl ControllerScan<'_> {
    fn scan_method(&self, member: Node<'_>, qualified_class: &str, output: &mut Emitter) {
        if !is_public_instance_method(member, self.source) {
            return;
        }
        let Some(method_name) = member
            .child_by_field_name("name")
            .and_then(|name| text(name, self.source))
        else {
            return;
        };
        if method_name.eq_ignore_ascii_case("actions") {
            if let Some(body) = member.child_by_field_name("body") {
                self.scan_returns(body, output);
            }
            return;
        }
        if let Some(action) = action_id(method_name) {
            let route_name = format!("{}/{action}", self.controller_id);
            let handler = format!("{qualified_class}::{method_name}");
            self.emit_route(member.byte_range(), &route_name, Some(handler), output);
        }
    }

    fn scan_returns(&self, root: Node<'_>, output: &mut Emitter) {
        let mut stack = vec![(root, 0usize)];
        while let Some((node, depth)) = stack.pop() {
            if !output.running() {
                return;
            }
            if depth >= output.max_depth {
                if node.named_child_count() > 0 {
                    output.truncate();
                }
                continue;
            }
            let parts: Vec<_> = children(node).collect();
            for item in parts.into_iter().rev() {
                match item.kind() {
                    "anonymous_function"
                    | "arrow_function"
                    | "function_definition"
                    | "class_declaration" => {}
                    "return_statement" => {
                        if let Some(array) = child(item, "array_creation_expression") {
                            self.scan_actions_array(array, output);
                        } else {
                            output.truncate();
                        }
                    }
                    _ => stack.push((item, depth + 1)),
                }
            }
        }
    }

    fn scan_actions_array(&self, array: Node<'_>, output: &mut Emitter) {
        for element in children(array) {
            if element.kind() != "array_element_initializer" {
                continue;
            }
            let mut parts = children(element);
            let (Some(key_node), Some(value_node)) = (parts.next(), parts.next()) else {
                continue;
            };
            let Some(key) = php::literal(key_node, self.source) else {
                output.truncate();
                continue;
            };
            if key.is_empty() || key.ends_with('.') {
                continue;
            }
            let handler = action_entry_handler(value_node, self.source, self.scope);
            let route_name = format!("{}/{key}", self.controller_id);
            self.emit_route(element.byte_range(), &route_name, handler, output);
        }
    }

    fn emit_route(
        &self,
        range: Range<usize>,
        route_name: &str,
        handler: Option<String>,
        output: &mut Emitter,
    ) {
        output.emit_php_route(
            range,
            route_name,
            None,
            Inferred,
            handler,
            Vec::new(),
            Some(Box::new(PhpRoute::Yii {
                base: self.base_class.clone(),
                path: self.path.to_owned(),
            })),
        );
    }
}

fn is_abstract_class(node: Node<'_>) -> bool {
    children(node).any(|part| part.kind() == "abstract_modifier")
}

fn base_class_name<'a>(node: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    let base_clause = child(node, "base_clause")?;
    let name_node = children(base_clause)
        .find(|part| matches!(part.kind(), "name" | "qualified_name" | "relative_name"))?;
    text(name_node, source)
}

fn is_public_instance_method(node: Node<'_>, source: &[u8]) -> bool {
    for part in children(node) {
        match part.kind() {
            "static_modifier" | "abstract_modifier" => return false,
            "visibility_modifier"
                if text(part, source)
                    .is_some_and(|visibility| !visibility.eq_ignore_ascii_case("public")) =>
            {
                return false;
            }
            _ => {}
        }
    }
    true
}

fn action_id(method_name: &str) -> Option<String> {
    if method_name.len() <= 6
        || !method_name
            .get(..6)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("action"))
        || method_name.eq_ignore_ascii_case("actions")
    {
        return None;
    }
    let suffix = &method_name[6..];
    suffix
        .chars()
        .any(|character| character.is_ascii_alphabetic())
        .then(|| lower_first(suffix))
}

fn action_entry_handler(node: Node<'_>, source: &[u8], scope: &Scope) -> Option<String> {
    if let Some(handler) = resolve_action_target(node, source, scope) {
        return Some(handler);
    }
    if node.kind() != "array_creation_expression" {
        return None;
    }
    for element in children(node) {
        if element.kind() != "array_element_initializer" {
            continue;
        }
        let mut parts = children(element);
        let (Some(key_node), Some(value_node)) = (parts.next(), parts.next()) else {
            continue;
        };
        if php::literal(key_node, source) == Some("class")
            && let Some(handler) = resolve_action_target(value_node, source, scope)
        {
            return Some(handler);
        }
    }
    None
}

fn resolve_action_target(node: Node<'_>, source: &[u8], scope: &Scope) -> Option<String> {
    if let Some(value) = php::literal(node, source) {
        return Some(value.to_owned());
    }
    php::class_constant(node, source).map(|class_name| scope.resolve(class_name))
}

fn lower_first(input: &str) -> String {
    let mut chars = input.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut lowered = String::with_capacity(input.len());
    lowered.push(first.to_ascii_lowercase());
    lowered.push_str(chars.as_str());
    lowered
}
