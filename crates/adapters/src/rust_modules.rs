//! Resolves the module that a Rust path names, from the module that writes it (FR-03).
//!
//! `crate::` starts at the calling target's root, `self::` and `super::` at the calling module,
//! and any other first segment is a child module, a `use` binding, or a crate name, in that
//! order. Search and the graph both decide call links here, so they cannot disagree.

use crate::cargo_paths::{Called, CrateMap};
use std::{collections::BTreeMap, rc::Rc};

mod facts;
mod layout;
pub use facts::{Definition, FileFacts, UseRow, is_free};

/// `use` bindings followed to reach one module.
const USE_DEPTH: usize = 3;
const PRIMITIVES: &[&str] = &[
    "bool", "char", "str", "f32", "f64", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16",
    "u32", "u64", "u128", "usize",
];
const STANDARD_CRATES: &[&str] = &["std", "core", "alloc"];
/// Whether the last segment names a type, as in `Vec::new()` or `u8::from()`.
pub fn is_type_path(qualifier: &str) -> bool {
    qualifier.rsplit('.').next().is_some_and(|last| {
        last.starts_with(|first: char| first.is_uppercase()) || PRIMITIVES.contains(&last)
    })
}

/// The published files that resolution reads.
pub trait Sources {
    fn exists(&mut self, path: &str) -> bool;
    fn facts(&mut self, path: &str) -> Rc<FileFacts>;
}

/// A module: a file, and the inline modules inside it.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Module {
    pub file: String,
    pub inline: Vec<String>,
}

/// What a call written with a path can reach.
#[derive(Debug, Eq, PartialEq)]
pub enum Reach {
    /// The path leaves the repository, or names a module that has no such definition.
    Nothing,
    /// The definitions of the called name in this module. `imported` when a `use` led there.
    /// Several, such as `cfg` variants, leave it unproven which one is built.
    Defined { module: Module, imported: bool },
    /// Nothing proves a module, so only the name is left.
    ByName,
}

enum Walk {
    Outside,
    Unknown,
    At(Module, bool),
}

/// A path written at one place of one file.
pub struct Place<'a> {
    pub file: &'a str,
    pub offset: u64,
}

pub struct Resolver<'a, S> {
    crates: &'a CrateMap,
    sources: &'a mut S,
}

impl<'a, S: Sources> Resolver<'a, S> {
    pub fn new(crates: &'a CrateMap, sources: &'a mut S) -> Self {
        Self { crates, sources }
    }

    /// What `name` written after the dot-separated `qualifier` reaches. A path that ends in a
    /// type names no module: only whether it leaves the repository is decided.
    pub fn reach(&mut self, place: &Place<'_>, qualifier: &str, name: &str) -> Reach {
        let here = self.module_of(place);
        let segments: Vec<&str> = qualifier.split('.').collect();
        match self.walk(&here, &segments, Some(place.offset), USE_DEPTH) {
            Walk::Outside => Reach::Nothing,
            _ if is_type_path(qualifier) => Reach::ByName,
            Walk::Unknown => Reach::ByName,
            Walk::At(module, imported) => self.member(module, name, imported),
        }
    }

    fn module_of(&mut self, place: &Place<'_>) -> Module {
        Module {
            file: place.file.to_owned(),
            inline: self.sources.facts(place.file).inline_at(place.offset),
        }
    }

    /// Follows a path written in `here`, at byte `at` of its file when that is known.
    fn walk(&mut self, here: &Module, segments: &[&str], at: Option<u64>, depth: usize) -> Walk {
        let Some((&head, mut rest)) = segments.split_first() else {
            return Walk::At(here.clone(), false);
        };
        let start = match head {
            "crate" => self.root(&here.file).map(|file| Walk::At(top(file), false)),
            "self" => Some(Walk::At(here.clone(), false)),
            "super" => {
                let mut above = self.parent(here);
                while let (Some(module), Some((&"super", left))) = (&above, rest.split_first()) {
                    above = self.parent(module);
                    rest = left;
                }
                above.map(|module| Walk::At(module, false))
            }
            _ => Some(self.head(here, head, at, depth)),
        };
        let mut found = start.unwrap_or(Walk::Unknown);
        for segment in rest {
            let Walk::At(module, imported) = found else {
                break;
            };
            found = match self.child(&module, segment) {
                Some(child) => Walk::At(child, imported),
                None => self
                    .bound(&module, segment, None, depth)
                    .unwrap_or(Walk::Unknown),
            };
        }
        found
    }

    /// The first segment of a path without `crate`, `self` or `super`.
    fn head(&mut self, here: &Module, name: &str, at: Option<u64>, depth: usize) -> Walk {
        if let Some(child) = self.child(here, name) {
            return if self.hidden(here, name, &child, at, depth) {
                Walk::Unknown
            } else {
                Walk::At(child, false)
            };
        }
        if let Some(found) = self.bound(here, name, at, depth) {
            return found;
        }
        match self.crates.called(&here.file, name) {
            Called::Outside => Walk::Outside,
            Called::Folder(folder) => self
                .library(&folder)
                .map_or(Walk::Unknown, |file| Walk::At(top(file), false)),
            Called::NoCrate if STANDARD_CRATES.contains(&name) => Walk::Outside,
            Called::NoCrate | Called::Unknown => Walk::Unknown,
        }
    }

    /// Whether a `use` in the function around `at` can hide the child module `name`. Outside
    /// functions, Rust rejects a second module of that name and prefers the child to a glob.
    fn hidden(
        &mut self,
        here: &Module,
        name: &str,
        child: &Module,
        at: Option<u64>,
        depth: usize,
    ) -> bool {
        let facts = self.sources.facts(&here.file);
        let inside = |row: &&UseRow| facts.in_function(row) && facts.applies(row, at);
        facts.uses.iter().filter(inside).any(|row| {
            let glob = row.local.is_none();
            // The names of an enum's variants hide no module.
            if !glob && row.local.as_deref() != Some(name)
                || glob && is_type_path(&row.module.replace("::", "."))
            {
                return false;
            }
            let segments: Vec<&str> = row.module.split("::").collect();
            let Some(depth) = depth.checked_sub(1) else {
                return true;
            };
            let Walk::At(source, _) = self.walk(here, &segments, Some(row.start), depth) else {
                return true;
            };
            let imported = if glob { name } else { row.imported.as_str() };
            self.child(&source, imported).as_ref() != Some(child)
                && self.may_hold_module(&source, imported, glob)
        })
    }

    /// Whether `name` in `module` can be a module rather than only a function or nothing.
    fn may_hold_module(&mut self, module: &Module, name: &str, glob: bool) -> bool {
        let facts = self.sources.facts(&module.file);
        let passes_on = facts.uses.iter().any(|row| {
            (row.local.is_none() || row.local.as_deref() == Some(name))
                && facts.applies(row, None)
                && facts.inline_at(row.start) == module.inline
        });
        facts.declarations(&module.inline, name) > 0
            || passes_on
            || !glob && !self.defines(module, name)
    }

    /// The module that a `use` in `module` binds to `name`. None without such a `use`.
    fn bound(
        &mut self,
        module: &Module,
        name: &str,
        at: Option<u64>,
        depth: usize,
    ) -> Option<Walk> {
        let paths = self.used(module, name, at);
        let mut paths = paths.iter();
        let (first, second) = (paths.next()?, paths.next());
        let Some(depth) = depth.checked_sub(1).filter(|_| second.is_none()) else {
            return Some(Walk::Unknown);
        };
        let segments: Vec<&str> = first.0.split("::").collect();
        // `use name::..` starts at a crate or child, never at the binding itself.
        if segments == [name] {
            return None;
        }
        Some(match self.walk(module, &segments, Some(*first.1), depth) {
            Walk::At(found, _) => Walk::At(found, true),
            other => other,
        })
    }

    /// The whole paths that `use` declarations bind to `name` at byte `at` of `module`, or in the
    /// whole module without `at`, each with the start of its declaration.
    fn used(&mut self, module: &Module, name: &str, at: Option<u64>) -> BTreeMap<String, u64> {
        let facts = self.sources.facts(&module.file);
        facts
            .uses
            .iter()
            .filter(|row| row.local.as_deref() == Some(name) && facts.applies(row, at))
            .filter(|row| facts.inline_at(row.start) == module.inline)
            .map(|row| (format!("{}::{}", row.module, row.imported), row.start))
            .collect()
    }

    /// The definition of `name` in a proven module, or the one it re-exports.
    fn member(&mut self, module: Module, name: &str, imported: bool) -> Reach {
        if self.defines(&module, name) {
            return Reach::Defined { module, imported };
        }
        let paths = self.used(&module, name, None);
        if let Some((path, start)) = paths.first_key_value() {
            let mut segments: Vec<&str> = path.split("::").collect();
            // A re-export under another name cannot be listed under this one.
            let same = paths.len() == 1 && segments.pop() == Some(name);
            return match self.walk(&module, &segments, Some(*start), USE_DEPTH) {
                Walk::At(target, _) if same && self.defines(&target, name) => Reach::Defined {
                    module: target,
                    imported: true,
                },
                Walk::Outside => Reach::Nothing,
                _ => Reach::ByName,
            };
        }
        let facts = self.sources.facts(&module.file);
        let glob = facts
            .uses
            .iter()
            .any(|row| row.local.is_none() && facts.inline_at(row.start) == module.inline);
        if glob { Reach::ByName } else { Reach::Nothing }
    }

    fn defines(&mut self, module: &Module, name: &str) -> bool {
        let facts = self.sources.facts(&module.file);
        !facts.starts(&module.inline, name).is_empty()
    }

    fn child(&mut self, module: &Module, name: &str) -> Option<Module> {
        let mut inline = module.inline.clone();
        inline.push(name.to_owned());
        let facts = self.sources.facts(&module.file);
        let declared = facts.declarations(&module.inline, name);
        if declared == 0 {
            return None;
        }
        let written_here = facts.has_body(&inline);
        let mut folder = self.module_folder(&module.file);
        for outer in &module.inline {
            folder = join(&folder, outer);
        }
        let files = [
            join(&folder, &format!("{name}.rs")),
            join(&folder, &format!("{name}/mod.rs")),
        ];
        let mut found = files.into_iter().filter(|file| self.sources.exists(file));
        match (found.next(), found.next()) {
            // `cfg` can choose between a body here and the file.
            (Some(_), _) if written_here && declared > 1 => None,
            // `mod x;` without its file, as with `#[path]`, shows nothing to resolve in.
            _ if written_here => Some(Module {
                file: module.file.clone(),
                inline,
            }),
            (Some(file), None) => Some(top(file)),
            _ => None,
        }
    }
}

fn top(file: String) -> Module {
    Module {
        file,
        inline: Vec::new(),
    }
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}
