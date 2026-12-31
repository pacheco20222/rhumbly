mod blade;
mod models;
mod relations;
mod views;

pub(super) use relations::RELATIONS;

use super::{
    AdapterDescriptor, AppAdapter, AppExtraction, AppLimits, Emitter, extract, php_relevance,
    readable,
};
use crate::{
    Language,
    application::LARAVEL_ADAPTER_ID,
    php_names::{Allowance, Namespaces},
};
use tree_sitter::Node;

pub(crate) struct Laravel;

impl AppAdapter for Laravel {
    fn descriptor(&self) -> AdapterDescriptor {
        AdapterDescriptor {
            id: LARAVEL_ADAPTER_ID,
            constructs: &[
                "Eloquent model tables, attribute lists, casts, relations and scopes",
                "Class and anonymous Blade components",
                "Blade view names, literal data and props, and PHP and Blade references",
            ],
        }
    }

    fn categories(&self) -> &'static [crate::application::AppCategory] {
        use crate::application::AppCategory::*;
        &[
            BladeComponent,
            EloquentAttribute,
            EloquentCast,
            EloquentModel,
            EloquentRelation,
            EloquentScope,
            View,
            ViewParameter,
            ViewReference,
        ]
    }

    fn supports(&self, path: &str) -> bool {
        path.ends_with(".php")
    }

    fn extract(&self, path: &str, source: &[u8], limits: AppLimits) -> AppExtraction {
        if path.ends_with(".blade.php") {
            let Some(mut output) = Emitter::new(LARAVEL_ADAPTER_ID, source, limits) else {
                return AppExtraction::limited();
            };
            blade::scan(path, source, &mut output);
            return output.finish();
        }
        if readable(source, limits) && !php_relevance::laravel(source) {
            return AppExtraction::default();
        }
        let mut namespaces = Namespaces::default();
        extract(
            LARAVEL_ADAPTER_ID,
            Language::Php,
            source,
            limits,
            |node, _bytes, output| match node.kind() {
                "program" => namespaces = Namespaces::read(node, source, output),
                "class_declaration" if let Some(scope) = namespaces.at(node.start_byte()) => {
                    models::class(node, source, scope, output);
                }
                "function_call_expression" | "scoped_call_expression"
                    if let Some(scope) = namespaces.at(node.start_byte()) =>
                {
                    views::reference(node, source, scope, output);
                }
                "member_call_expression" if let Some(scope) = namespaces.at(node.start_byte()) => {
                    views::chained_data(node, source, scope, output);
                }
                _ => {}
            },
        )
    }
}

fn within_depth(node: Node<'_>, output: &mut Emitter) -> bool {
    let mut cursor = node;
    for _ in 0..output.max_depth {
        let Some(parent) = cursor.parent() else {
            return true;
        };
        cursor = parent;
    }
    if cursor.parent().is_some() {
        output.truncate();
        return false;
    }
    true
}

impl Allowance for Emitter {
    fn active(&mut self) -> bool {
        active(self)
    }

    fn truncate(&mut self) {
        Self::truncate(self);
    }
}

fn active(output: &mut Emitter) -> bool {
    if output.running() {
        return true;
    }
    output.truncate();
    false
}
