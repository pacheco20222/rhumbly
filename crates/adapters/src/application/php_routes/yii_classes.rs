//! Index of Yii inheritance declarations, qualified in their PHP file scopes.

use super::{
    super::frameworks::php_relevance::contains_ignoring_case, ScopeAllowance,
    class_scanner::scan_php_classes,
};
use crate::{
    Language,
    php_names::{Namespaces, qualify},
};
use std::{collections::HashMap, time::Instant};

const MAX_INHERITANCE_DEPTH: usize = 8;

#[derive(Default)]
pub(super) struct YiiClasses(HashMap<String, Vec<Class>>);

struct Class {
    path: String,
    base: Option<String>,
}

pub(super) enum BaseResolution {
    Match,
    Other,
    Unresolved,
}

impl YiiClasses {
    pub(super) fn read(
        &mut self,
        path: &str,
        source: &[u8],
        deadline: Instant,
    ) -> Option<Vec<String>> {
        let declarations = scan_php_classes(source);
        let mut names = Vec::with_capacity(declarations.len());
        let namespaces = if !declarations.is_empty()
            && (contains_ignoring_case(source, b"namespace")
                || contains_ignoring_case(source, b"use"))
        {
            let now = Instant::now();
            let tree = crate::parse(
                Language::Php,
                source,
                now,
                deadline.saturating_duration_since(now),
            )
            .ok()?;
            let mut allowance = ScopeAllowance {
                deadline,
                complete: true,
            };
            let scopes = Namespaces::read(tree.root_node(), source, &mut allowance);
            if !allowance.complete {
                return None;
            }
            Some(scopes)
        } else {
            None
        };
        for decl in declarations {
            let scope = namespaces
                .as_ref()
                .and_then(|scopes| scopes.at(decl.offset));
            let name = qualify(scope.map_or("", |scope| &scope.namespace), &decl.name)
                .to_ascii_lowercase();
            let base = decl.base.map(|base| {
                scope
                    .map_or_else(
                        || base.trim_start_matches('\\').to_owned(),
                        |scope| scope.resolve(&base),
                    )
                    .to_ascii_lowercase()
            });
            self.0.entry(name.clone()).or_default().push(Class {
                base,
                path: path.to_owned(),
            });
            names.push(name);
        }
        Some(names)
    }

    pub(super) fn extends_controller(&self, base: &str, path: &str) -> BaseResolution {
        self.walk(
            &base.to_ascii_lowercase(),
            path,
            "ccontroller",
            Some("controller"),
        )
    }

    pub(super) fn extends_module(&self, name: &str, path: &str) -> bool {
        matches!(
            self.walk(name, path, "cwebmodule", None),
            BaseResolution::Match
        )
    }

    fn walk<'a>(
        &'a self,
        mut name: &'a str,
        mut path: &'a str,
        terminal: &str,
        fallback: Option<&str>,
    ) -> BaseResolution {
        for depth in 0..=MAX_INHERITANCE_DEPTH {
            if name == terminal {
                return BaseResolution::Match;
            }
            let Some(classes) = self.0.get(name) else {
                return if fallback == Some(name) {
                    BaseResolution::Match
                } else {
                    BaseResolution::Unresolved
                };
            };
            let Some(class) = nearest(classes, path) else {
                return BaseResolution::Unresolved;
            };
            let Some(base) = class.base.as_deref() else {
                return BaseResolution::Other;
            };
            if depth == MAX_INHERITANCE_DEPTH {
                break;
            }
            name = base;
            path = &class.path;
        }
        BaseResolution::Unresolved
    }
}

fn nearest<'a>(classes: &'a [Class], path: &str) -> Option<&'a Class> {
    let mut best = None;
    let mut best_rank = None;
    let directory = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    for class in classes {
        let class_directory = class.path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let mut common = 0;
        let mut protected = None;
        for (left, right) in directory.split('/').zip(class_directory.split('/')) {
            if left != right {
                break;
            }
            common += usize::from(!left.is_empty());
            if left == "protected" {
                protected = Some(common);
            }
        }
        let rank = (protected.is_some(), protected.unwrap_or(common));
        match best_rank {
            Some(previous) if previous > rank => {}
            Some(previous) if previous == rank => best = None,
            _ => {
                best_rank = Some(rank);
                best = Some(class);
            }
        }
    }
    best
}
