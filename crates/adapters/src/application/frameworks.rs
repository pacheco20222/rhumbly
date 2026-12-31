use super::{
    AdapterDescriptor, AppAdapter, AppCategory, AppExtraction, AppLimits, Emitter,
    MAX_APP_INPUT_BYTES,
};
use crate::Language;
use tree_sitter::Node;

pub(super) mod csharp;
mod go;
mod laravel;
pub(super) use laravel::Laravel;
pub(super) mod php;
pub(super) mod php_laravel;
pub(super) mod php_relevance;
mod python;
mod rust;
mod script;
mod yii;
pub(super) use yii::Yii;

pub(super) struct AspNetCore;
pub(super) struct PhpWeb;

impl AppAdapter for AspNetCore {
    fn descriptor(&self) -> AdapterDescriptor {
        AdapterDescriptor {
            id: "rhumbly.framework.aspnetcore/1",
            constructs: &[
                "Route and HttpGet/Post/Put/Delete/Patch attributes with literal templates",
                "Controller and action template combinations",
                "MapGet/Post/Put/Delete/Patch with literal templates",
                "MapMethods with a literal template and literal HTTP method array",
                "MapGroup literal prefixes through endpoint conventions and builder parameters",
                "AddScoped/AddSingleton/AddTransient with generic types or typeof arguments",
                "Use* middleware on app or an IApplicationBuilder parameter",
            ],
        }
    }

    fn categories(&self) -> &'static [AppCategory] {
        &[
            AppCategory::Route,
            AppCategory::DiRegistration,
            AppCategory::Middleware,
        ]
    }

    fn supports(&self, path: &str) -> bool {
        path.ends_with(".cs")
    }

    fn extract(&self, _path: &str, source: &[u8], limits: AppLimits) -> AppExtraction {
        let mut extraction = extract(
            self.descriptor().id,
            Language::CSharp,
            source,
            limits,
            csharp::visit,
        );
        csharp::settle_within_file(source, limits, &mut extraction);
        extraction
    }
}

impl AppAdapter for PhpWeb {
    fn descriptor(&self) -> AdapterDescriptor {
        AdapterDescriptor {
            id: "rhumbly.framework.php_web/1",
            constructs: &[
                "Laravel routes, groups, file prefixes, Filament panel routes, resources, handlers and middleware",
                "Symfony Route attributes with literal paths",
                "Laravel $this->app->bind/singleton with class constants or literal names",
            ],
        }
    }

    fn categories(&self) -> &'static [AppCategory] {
        &[AppCategory::Route, AppCategory::DiRegistration]
    }

    fn supports(&self, path: &str) -> bool {
        path.ends_with(".php") && !path.ends_with(".blade.php")
    }

    fn extract(&self, path: &str, source: &[u8], limits: AppLimits) -> AppExtraction {
        if readable(source, limits) && !php_relevance::web(source) {
            return AppExtraction::default();
        }
        php::extract(self.descriptor().id, path, source, limits)
    }
}

/// Whether the source is within the size limit. A larger file is reported as not read.
fn readable(source: &[u8], limits: AppLimits) -> bool {
    source.len() <= limits.max_input_bytes.min(MAX_APP_INPUT_BYTES)
}

fn extract(
    id: &'static str,
    language: Language,
    source: &[u8],
    limits: AppLimits,
    mut visit: impl FnMut(Node<'_>, &[u8], &mut Emitter),
) -> AppExtraction {
    let Some(mut emitter) = Emitter::new(id, source, limits) else {
        return AppExtraction::limited();
    };
    if !emitter.running() {
        return emitter.finish();
    }
    let remaining = emitter
        .deadline
        .saturating_duration_since(std::time::Instant::now());
    let Ok(tree) = crate::parse(language, source, std::time::Instant::now(), remaining) else {
        return AppExtraction::limited();
    };
    if tree.root_node().has_error() {
        emitter.truncate();
    }
    let mut cursor = tree.walk();
    let mut depth = 0;
    while emitter.running() {
        let node = cursor.node();
        if !node.is_error() && !node.is_missing() && !node.is_extra() {
            visit(node, source, &mut emitter);
            if depth < emitter.max_depth && cursor.goto_first_child() {
                depth += 1;
                continue;
            }
            if depth >= emitter.max_depth && node.named_child_count() > 0 {
                emitter.truncate();
            }
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return emitter.finish();
            }
            depth -= 1;
        }
    }
    emitter.finish()
}

pub(super) fn children(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    let mut cursor = node.walk();
    let mut current = cursor.goto_first_child().then(|| cursor.node());
    std::iter::from_fn(move || {
        let node = current?;
        current = cursor.goto_next_sibling().then(|| cursor.node());
        Some(node)
    })
    .filter(|node| node.is_named() && !node.is_extra())
}

pub(super) fn child<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    children(node).find(|node| node.kind() == kind)
}

pub(super) fn text<'a>(node: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    node.utf8_text(source).ok()
}

pub(super) fn argument(node: Node<'_>) -> Option<Node<'_>> {
    let name = node.child_by_field_name("name");
    children(node).find(|child| Some(*child) != name)
}

fn quoted<'a>(node: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    let literal = text(node, source)?;
    let delimiter = literal.chars().next()?;
    if !matches!(delimiter, '\'' | '"') {
        return None;
    }
    literal.strip_prefix(delimiter)?.strip_suffix(delimiter)
}

macro_rules! route_adapter {
    ($name:ident, $id:literal, $languages:expr, $visitor:path, $constructs:expr) => {
        pub(super) struct $name;

        impl AppAdapter for $name {
            fn descriptor(&self) -> AdapterDescriptor {
                AdapterDescriptor {
                    id: $id,
                    constructs: $constructs,
                }
            }

            fn categories(&self) -> &'static [AppCategory] {
                &[AppCategory::Route]
            }

            fn supports(&self, path: &str) -> bool {
                rhumbly_core::RelativePath::new(path)
                    .ok()
                    .and_then(|path| Language::for_path(&path))
                    .is_some_and(|language| $languages.contains(&language))
            }

            fn extract(&self, path: &str, source: &[u8], limits: AppLimits) -> AppExtraction {
                let Some(language) = rhumbly_core::RelativePath::new(path)
                    .ok()
                    .and_then(|path| Language::for_path(&path))
                    .filter(|language| $languages.contains(language))
                else {
                    return AppExtraction::default();
                };
                extract(self.descriptor().id, language, source, limits, $visitor)
            }
        }
    };
}

route_adapter!(
    RustWeb,
    "rhumbly.framework.rust_web/1",
    [Language::Rust],
    rust::visit,
    &["Axum Router route calls and Actix-web route calls and HTTP method attributes"]
);
route_adapter!(
    ScriptWeb,
    "rhumbly.framework.script_web/1",
    [Language::TypeScript, Language::JavaScript],
    script::visit,
    &[
        "Express and Fastify literal method routes",
        "NestJS literal Controller and HTTP method decorators"
    ]
);
route_adapter!(
    PythonWeb,
    "rhumbly.framework.python_web/1",
    [Language::Python],
    python::visit,
    &["FastAPI and Flask method and route decorators with literal paths"]
);
route_adapter!(
    GoWeb,
    "rhumbly.framework.go_web/1",
    [Language::Go],
    go::visit,
    &["net/http HandleFunc and Gin and Echo literal method routes"]
);

fn literal_path<'a>(node: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    if !matches!(
        node.kind(),
        "string" | "string_literal" | "interpreted_string_literal"
    ) || node.has_error()
    {
        return None;
    }
    let value = quoted(node, source)?;
    // Escape decoding and interpolation differ by language. Only emit verbatim paths.
    (!value.contains(['\\', '\n', '\r'])
        && !node
            .named_children(&mut node.walk())
            .any(|child| matches!(child.kind(), "interpolation" | "template_substitution"))
        && (!node.kind().eq("string") || !value.contains(['\'', '"'])))
    .then_some(value)
}

fn http_method(name: &str) -> Option<&'static str> {
    match name {
        "get" | "GET" | "Get" => Some("GET"),
        "post" | "POST" | "Post" => Some("POST"),
        "put" | "PUT" | "Put" => Some("PUT"),
        "patch" | "PATCH" | "Patch" => Some("PATCH"),
        "delete" | "DELETE" | "Delete" => Some("DELETE"),
        "head" | "HEAD" | "Head" => Some("HEAD"),
        "options" | "OPTIONS" | "Options" => Some("OPTIONS"),
        _ => None,
    }
}

// Search nearby preceding declarations without crossing a function or class scope.
fn earlier_sibling<'tree, T>(
    mut node: Node<'tree>,
    mut inspect: impl FnMut(Node<'tree>) -> Option<T>,
) -> Option<T> {
    let mut remaining = 128_usize;
    for _ in 0..8 {
        let parent = node.parent()?;
        if matches!(parent.kind(), "program" | "module" | "statement_block") {
            let mut current = node.prev_named_sibling();
            while let Some(sibling) = current {
                remaining = remaining.checked_sub(1_usize)?;
                if let Some(found) = inspect(sibling) {
                    return Some(found);
                }
                current = sibling.prev_named_sibling();
            }
            return None;
        }
        node = parent;
    }
    None
}
