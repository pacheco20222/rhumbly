//! Cross-file PHP route resolution (Yii 1.1 inheritance/modules and Laravel file prefixes).

mod class_scanner;
mod laravel;
mod yii_classes;

use super::{
    AppFact, MAX_APP_INPUT_BYTES, clip_handler, clip_middleware,
    frameworks::{
        php_laravel::{full_url_fits, normalize_full_url, route_file_root},
        php_relevance::contains_ignoring_case,
    },
    routes::PrefixSource,
};
use crate::php_names::Allowance;
use laravel::{LaravelClaim, LaravelRouting};
use rhumbly_core::Certainty;
use std::{collections::HashMap, time::Instant};
use yii_classes::{BaseResolution, YiiClasses};

/// Pending cross-file resolution attached to a PHP route fact.
#[derive(Clone, Debug)]
pub(crate) enum PhpRoute {
    Yii {
        base: String,
        path: String,
    },
    Laravel {
        path: String,
        literal: String,
        relative_string_handler: Option<String>,
    },
}

/// How a PHP route fact was settled against the indexed PHP files.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PhpRouteOutcome {
    Unchanged,
    Joined(Option<PrefixSource>),
    Unresolved,
    /// The candidate fact is not a valid route once cross-file inheritance is checked.
    Drop,
    Incomplete,
    Limited,
}

/// Cross-file PHP metadata (class inheritance, Yii module files, and Laravel routing claims).
#[derive(Default)]
pub struct PhpRouteLinks {
    classes: YiiClasses,
    /// Lowercased `<directory>/<segment>module.php` path -> lowercased class names declared in it.
    module_files: HashMap<String, Vec<String>>,
    laravel: LaravelRouting,
    incomplete: bool,
}

impl PhpRouteLinks {
    /// Reads indexed PHP files needed for cross-file PHP route resolution.
    pub fn read(
        paths: &[&str],
        deadline: Instant,
        mut read: impl FnMut(usize, &mut Vec<u8>) -> bool,
    ) -> (Self, Option<usize>) {
        let mut links = Self::default();
        let has_yii_controller = paths.iter().any(|path| is_yii_controller_path(path));
        if paths.is_empty() {
            return (links, None);
        }
        let mut buffer = Vec::new();
        let mut oversized = None;
        for (index, path) in paths.iter().enumerate() {
            if Instant::now() >= deadline {
                links.incomplete = true;
                return (links, Some(index));
            }
            if !has_yii_controller && !may_be_laravel_routing_path(path) {
                continue;
            }
            if !read(index, &mut buffer) {
                links.incomplete = true;
                return (links, Some(index));
            }
            if buffer.len() > MAX_APP_INPUT_BYTES {
                if may_be_laravel_routing_path(path) {
                    links.mark_incomplete();
                    oversized.get_or_insert(index);
                }
                continue;
            }
            if has_yii_controller && contains_ignoring_case(&buffer, b"class") {
                let Some(classes) = links.classes.read(path, &buffer, deadline) else {
                    links.incomplete = true;
                    return (links, Some(index));
                };
                if path.to_ascii_lowercase().ends_with("module.php") {
                    links
                        .module_files
                        .insert(path.to_ascii_lowercase(), classes);
                }
            }
            if may_be_laravel_routing_path(path)
                && LaravelRouting::may_declare_routing(&buffer)
                && !links.laravel.scan_file(index, path, &buffer, deadline)
            {
                links.incomplete = true;
                return (links, Some(index));
            }
        }
        (links, oversized)
    }

    pub fn mark_incomplete(&mut self) {
        self.incomplete = true;
    }

    /// Settles a PHP route fact in place.
    pub fn settle(&self, fact: &mut AppFact) -> PhpRouteOutcome {
        let Some(route) = fact.php_route.take() else {
            return PhpRouteOutcome::Unchanged;
        };
        match *route {
            PhpRoute::Yii { base, path } => self.settle_yii(&base, &path, fact),
            PhpRoute::Laravel {
                path,
                literal,
                relative_string_handler,
            } => self.settle_laravel(&path, literal, relative_string_handler.as_deref(), fact),
        }
    }

    fn settle_laravel(
        &self,
        path: &str,
        literal: String,
        relative_string_handler: Option<&str>,
        fact: &mut AppFact,
    ) -> PhpRouteOutcome {
        let (root, default) = path.rsplit_once("/routes/").map_or_else(
            || ("", path.strip_prefix("routes/").unwrap_or("")),
            |(root, file)| (root, file),
        );
        if path.rsplit_once('/').is_some_and(|(directory, file)| {
            !file.starts_with('.')
                && file.ends_with(".php")
                && self.laravel.included_route_directories.contains(directory)
        }) {
            fact.name = literal;
            fact.certainty = Certainty::Unresolved;
            return PhpRouteOutcome::Unresolved;
        }
        if let Some(claim) = self.laravel.claims.get(path)
            && !self.incomplete
        {
            return match claim {
                LaravelClaim::Known {
                    prefix,
                    middleware,
                    namespace,
                    source,
                    root: claim_root,
                } if !self.laravel.unknown_roots.contains(claim_root) => {
                    if !full_url_fits(prefix, &fact.name) {
                        fact.name = literal;
                        fact.certainty = Certainty::Unresolved;
                        return PhpRouteOutcome::Limited;
                    }
                    if !namespace.is_empty()
                        && let Some(handler) = relative_string_handler
                    {
                        fact.handler = Some(crate::php_names::qualify(
                            namespace.trim_start_matches('\\'),
                            handler,
                        ));
                    }
                    if !middleware.is_empty() {
                        let mut combined = middleware.clone();
                        combined.extend(std::mem::take(&mut fact.middleware));
                        fact.middleware = combined;
                    }
                    fact.name = normalize_full_url(prefix, &fact.name);
                    fact.certainty = Certainty::Inferred;
                    if clip_copied_text(fact) {
                        return PhpRouteOutcome::Limited;
                    }
                    PhpRouteOutcome::Joined(Some(source.clone()))
                }
                _ => {
                    fact.name = literal;
                    fact.certainty = Certainty::Unresolved;
                    if matches!(claim, LaravelClaim::Limited) {
                        PhpRouteOutcome::Limited
                    } else {
                        PhpRouteOutcome::Unresolved
                    }
                }
            };
        }
        if !self.incomplete && !self.laravel.custom_roots.contains(root) {
            let prefix = match default {
                "web.php" => Some(""),
                "api.php" => Some("api"),
                _ => None,
            };
            if let Some(prefix) = prefix {
                if !full_url_fits(prefix, &fact.name) {
                    fact.name = literal;
                    fact.certainty = Certainty::Unresolved;
                    return PhpRouteOutcome::Limited;
                }
                fact.name = normalize_full_url(prefix, &fact.name);
                fact.certainty = Certainty::Inferred;
                return PhpRouteOutcome::Joined(None);
            }
        }
        fact.name = literal;
        fact.certainty = Certainty::Unresolved;
        if self.incomplete {
            PhpRouteOutcome::Incomplete
        } else {
            PhpRouteOutcome::Unresolved
        }
    }

    fn settle_yii(&self, base: &str, path: &str, fact: &mut AppFact) -> PhpRouteOutcome {
        match self.classes.extends_controller(base, path) {
            BaseResolution::Match => {}
            BaseResolution::Other if !self.incomplete => return PhpRouteOutcome::Drop,
            BaseResolution::Other | BaseResolution::Unresolved if self.incomplete => {
                fact.certainty = Certainty::Unresolved;
                return PhpRouteOutcome::Incomplete;
            }
            BaseResolution::Other | BaseResolution::Unresolved => {
                fact.certainty = Certainty::Unresolved;
                return PhpRouteOutcome::Unresolved;
            }
        }
        let Some(prefix) = self.yii_module_prefix(path) else {
            fact.certainty = Certainty::Unresolved;
            return if self.incomplete {
                PhpRouteOutcome::Incomplete
            } else {
                PhpRouteOutcome::Unresolved
            };
        };
        if !prefix.is_empty() {
            fact.name = format!("{prefix}/{}", fact.name);
        }
        PhpRouteOutcome::Joined(None)
    }

    fn yii_module_prefix(&self, path: &str) -> Option<String> {
        let parts: Vec<&str> = path.split('/').collect();
        let Some(controller_index) = parts.iter().rposition(|segment| *segment == "controllers")
        else {
            return Some(String::new());
        };
        let mut modules = Vec::new();
        let mut index = 0;
        while index < controller_index {
            let directory_name = parts[index];
            if directory_name == "modules" {
                let module_index = index + 1;
                if module_index >= controller_index
                    || !self.is_yii_module_directory(&parts[..=module_index], parts[module_index])
                {
                    return None;
                }
                modules.push(parts[module_index]);
                index += 2;
                continue;
            }
            if !directory_name.is_empty()
                && self.is_yii_module_directory(&parts[..=index], directory_name)
            {
                modules.push(directory_name);
            }
            index += 1;
        }
        Some(modules.join("/"))
    }

    fn is_yii_module_directory(&self, directory_parts: &[&str], directory_name: &str) -> bool {
        if directory_name.is_empty() {
            return false;
        }
        let directory_path = directory_parts.join("/");
        let candidate = format!("{directory_path}/{directory_name}module.php").to_ascii_lowercase();
        self.module_files.get(&candidate).is_some_and(|classes| {
            classes
                .iter()
                .any(|class_name| self.classes.extends_module(class_name, &candidate))
        })
    }
}

/// Fast path filter for files that can declare Laravel file-level routing
/// (route files, bootstrap files, and providers).
fn may_be_laravel_routing_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with("bootstrap/")
        || lower.contains("/bootstrap/")
        || lower.ends_with("provider.php")
        || route_file_root(path).is_some()
}

/// Fast path check for Yii 1.1 controller files (`.../controllers/.../<Name>Controller.php`).
pub(crate) fn is_yii_controller_path(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    let Some(controller_index) = parts.iter().rposition(|segment| *segment == "controllers") else {
        return false;
    };
    let Some(file_name) = parts.last() else {
        return false;
    };
    if controller_index + 1 >= parts.len() || file_name.ends_with(".blade.php") {
        return false;
    }
    let Some(stem) = file_name.strip_suffix(".php") else {
        return false;
    };
    stem.len() > "Controller".len() && stem.ends_with("Controller")
}

struct ScopeAllowance {
    deadline: Instant,
    complete: bool,
}

impl Allowance for ScopeAllowance {
    fn active(&mut self) -> bool {
        self.complete &= Instant::now() < self.deadline;
        self.complete
    }

    fn truncate(&mut self) {
        self.complete = false;
    }
}

/// Drops the text a claim made longer than one fact may hold.
fn clip_copied_text(fact: &mut AppFact) -> bool {
    clip_handler(&mut fact.handler) | clip_middleware(&mut fact.middleware)
}
