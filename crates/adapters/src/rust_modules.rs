//! Resolves the module that a Rust path names, from the module that writes it (FR-03).
//!
//! `crate::` starts at the calling target's root, `self::` and `super::` at the calling module,
//! and any other first segment is a child module, a `use` binding, or a crate name, in that
//! order. Search and the graph both decide call links here, so they cannot disagree.

use crate::cargo_paths::{Called, CrateMap};
use rhumbly_core::SymbolKind;
use std::{collections::BTreeSet, rc::Rc};

/// `use` bindings followed to reach one module.
const USE_DEPTH: usize = 3;
const PRIMITIVES: &[&str] = &[
    "bool", "char", "str", "f32", "f64", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16",
    "u32", "u64", "u128", "usize",
];
const STANDARD_CRATES: &[&str] = &["std", "core", "alloc"];
/// Folders whose own `.rs` files are each a crate of their own.
const TARGET_FOLDERS: &[&str] = &["src/bin", "tests", "examples", "benches"];

/// One name that a `use` declaration binds; a glob has no local name.
pub struct UseRow {
    pub local: Option<String>,
    pub imported: String,
    /// The path before the imported name, as `a::b`.
    pub module: String,
    pub start: u64,
}

/// What path resolution needs to know about one file.
#[derive(Default)]
pub struct FileFacts {
    /// Modules by name and byte range, both declarations and inline bodies.
    pub modules: Vec<(String, u64, u64)>,
    /// Definitions that a module path can name, by name and start byte.
    pub free: Vec<(String, u64)>,
    pub uses: Vec<UseRow>,
}

/// A definition as resolution reads it: kind, name, container and byte range.
pub type Definition<'a> = (SymbolKind, &'a str, Option<&'a str>, u64, u64);

/// Whether a module path can name a definition of this kind.
pub fn is_free(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Function | SymbolKind::Struct | SymbolKind::Macro
    )
}

/// Whether the last segment names a type, as in `Vec::new()` or `u8::from()`.
pub fn is_type_path(qualifier: &str) -> bool {
    qualifier.rsplit('.').next().is_some_and(|last| {
        last.starts_with(|first: char| first.is_uppercase()) || PRIMITIVES.contains(&last)
    })
}

impl FileFacts {
    pub fn new<'a>(
        definitions: impl Iterator<Item = Definition<'a>> + Clone,
        uses: Vec<UseRow>,
    ) -> Self {
        let mut facts = Self {
            uses,
            ..Self::default()
        };
        facts.modules = definitions
            .clone()
            .filter(|definition| definition.0 == SymbolKind::Module)
            .map(|(_, name, _, start, end)| (name.to_owned(), start, end))
            .collect();
        // A definition inside a function has no path, so its container is more than modules.
        facts.free = definitions
            .filter(|(kind, _, container, start, _)| {
                is_free(*kind) && container.unwrap_or("") == facts.inline_at(*start).join(".")
            })
            .map(|(_, name, _, start, _)| (name.to_owned(), start))
            .collect();
        facts
    }

    /// Whether this file writes anything inside the module.
    fn has_body(&self, inline: &[String]) -> bool {
        let inside = |start: u64| self.inline_at(start).starts_with(inline);
        self.modules.iter().any(|(_, start, _)| inside(*start))
            || self.free.iter().any(|(_, start)| inside(*start))
            || self.uses.iter().any(|row| inside(row.start))
    }

    /// The start bytes of the definitions of `name` in one inline module.
    pub fn starts(&self, inline: &[String], name: &str) -> Vec<u64> {
        self.free
            .iter()
            .filter(|(found, start)| found == name && self.inline_at(*start) == inline)
            .map(|(_, start)| *start)
            .collect()
    }

    /// The inline modules around a byte of the file, outermost first.
    pub fn inline_at(&self, offset: u64) -> Vec<String> {
        let mut around: Vec<_> = self
            .modules
            .iter()
            .filter(|(_, start, end)| *start < offset && offset < *end)
            .collect();
        around.sort_by_key(|(_, start, _)| *start);
        around.iter().map(|(name, _, _)| name.clone()).collect()
    }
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
        match self.walk(&here, &segments, USE_DEPTH) {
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

    fn walk(&mut self, here: &Module, segments: &[&str], depth: usize) -> Walk {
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
            _ => Some(self.head(here, head, depth)),
        };
        let mut found = start.unwrap_or(Walk::Unknown);
        for segment in rest {
            let Walk::At(module, imported) = found else {
                break;
            };
            found = match self.child(&module, segment) {
                Some(child) => Walk::At(child, imported),
                None => self.bound(&module, segment, depth).unwrap_or(Walk::Unknown),
            };
        }
        found
    }

    /// The first segment of a path without `crate`, `self` or `super`.
    fn head(&mut self, here: &Module, name: &str, depth: usize) -> Walk {
        if let Some(child) = self.child(here, name) {
            return if self.shadowed(here, name, &child, depth) {
                Walk::Unknown
            } else {
                Walk::At(child, false)
            };
        }
        if let Some(found) = self.bound(here, name, depth) {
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

    /// Whether a `use` can hide the child module `name`. Rust allows both only when the `use` is
    /// inside a function, or when it binds a function, which a path cannot continue through.
    fn shadowed(&mut self, here: &Module, name: &str, child: &Module, depth: usize) -> bool {
        self.used(here, name).iter().any(|path| {
            let mut segments: Vec<&str> = path.split("::").collect();
            let imported = segments.pop().unwrap_or(name);
            let Walk::At(source, _) = self.walk_past(here, &segments, name, child, depth) else {
                return true;
            };
            self.child(&source, imported).as_ref() != Some(child)
                && !self.defines(&source, imported)
        })
    }

    /// Walks the path of a `use` that binds `name`, where `name` itself means the child module.
    fn walk_past(
        &mut self,
        here: &Module,
        segments: &[&str],
        name: &str,
        child: &Module,
        depth: usize,
    ) -> Walk {
        match (segments.split_first(), depth.checked_sub(1)) {
            (Some((head, rest)), Some(depth)) if *head == name => {
                let path: Vec<&str> = std::iter::once("self")
                    .chain(rest.iter().copied())
                    .collect();
                self.walk(child, &path, depth)
            }
            (_, Some(depth)) => self.walk(here, segments, depth),
            (_, None) => Walk::Unknown,
        }
    }

    /// The module that a `use` in `module` binds to `name`. None without such a `use`.
    fn bound(&mut self, module: &Module, name: &str, depth: usize) -> Option<Walk> {
        let paths = self.used(module, name);
        let mut paths = paths.iter();
        let (first, second) = (paths.next()?, paths.next());
        let Some(depth) = depth.checked_sub(1).filter(|_| second.is_none()) else {
            return Some(Walk::Unknown);
        };
        let segments: Vec<&str> = first.split("::").collect();
        // `use name::..` starts at a crate or child, never at the binding itself.
        if segments == [name] {
            return None;
        }
        Some(match self.walk(module, &segments, depth) {
            Walk::At(found, _) => Walk::At(found, true),
            other => other,
        })
    }

    /// The whole paths that the `use` declarations of `module` bind to `name`.
    fn used(&mut self, module: &Module, name: &str) -> BTreeSet<String> {
        let facts = self.sources.facts(&module.file);
        facts
            .uses
            .iter()
            .filter(|row| row.local.as_deref() == Some(name))
            .filter(|row| facts.inline_at(row.start) == module.inline)
            .map(|row| format!("{}::{}", row.module, row.imported))
            .collect()
    }

    /// The definition of `name` in a proven module, or the one it re-exports.
    fn member(&mut self, module: Module, name: &str, imported: bool) -> Reach {
        if self.defines(&module, name) {
            return Reach::Defined { module, imported };
        }
        let paths = self.used(&module, name);
        if let Some(path) = paths.first() {
            let mut segments: Vec<&str> = path.split("::").collect();
            // A re-export under another name cannot be listed under this one.
            let same = paths.len() == 1 && segments.pop() == Some(name);
            return match self.walk(&module, &segments, USE_DEPTH) {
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
        let declared = facts
            .modules
            .iter()
            .filter(|(found, start, _)| found == name && facts.inline_at(*start) == module.inline)
            .count();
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

    fn parent(&mut self, module: &Module) -> Option<Module> {
        if !module.inline.is_empty() {
            let mut parent = module.clone();
            parent.inline.pop();
            return Some(parent);
        }
        if self.is_target_root(&module.file) {
            return None;
        }
        let (folder, file) = split(&module.file);
        let (folder, name) = match file {
            "mod.rs" => {
                let (above, name) = split(folder);
                (above, name)
            }
            _ => (folder, file.trim_end_matches(".rs")),
        };
        self.owner(folder, name).map(top)
    }

    /// The file that declares `mod child;` for a file in `folder`. A `#[path]` elsewhere can
    /// make any other neighbour the wrong parent.
    fn owner(&mut self, folder: &str, child: &str) -> Option<String> {
        let beside = (!folder.is_empty()).then(|| format!("{folder}.rs"));
        let found: Vec<String> = ["mod.rs", "lib.rs", "main.rs"]
            .iter()
            .map(|file| join(folder, file))
            .chain(beside)
            .filter(|file| self.sources.exists(file))
            .collect();
        found.into_iter().find(|file| {
            let facts = self.sources.facts(file);
            facts.modules.iter().any(|(name, _, _)| name == child)
        })
    }

    /// The folder of the package that holds `file`.
    fn package<'f>(&self, file: &'f str) -> (String, &'f str) {
        let folder = self
            .crates
            .folder(file)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                file.rsplit_once("src/").map_or(String::new(), |(root, _)| {
                    root.trim_end_matches('/').to_owned()
                })
            });
        let relative = file
            .strip_prefix(&folder)
            .map_or(file, |rest| rest.trim_start_matches('/'));
        (folder, relative)
    }

    fn is_target_root(&self, file: &str) -> bool {
        let (_, relative) = self.package(file);
        let (folder, name) = split(relative);
        matches!(relative, "src/lib.rs" | "src/main.rs" | "build.rs")
            || TARGET_FOLDERS.contains(&folder)
            || name == "main.rs" && TARGET_FOLDERS.contains(&split(folder).0)
    }

    /// Where the child modules of `file` live.
    fn module_folder(&self, file: &str) -> String {
        let (folder, name) = split(file);
        if matches!(name, "mod.rs" | "lib.rs" | "main.rs") || self.is_target_root(file) {
            folder.to_owned()
        } else {
            join(folder, name.trim_end_matches(".rs"))
        }
    }

    /// The root of the crate that `file` is compiled into.
    fn root(&mut self, file: &str) -> Option<String> {
        if self.is_target_root(file) {
            return Some(file.to_owned());
        }
        let (package, relative) = self.package(file);
        let inside = TARGET_FOLDERS.iter().find_map(|folder| {
            let rest = relative.strip_prefix(folder)?.strip_prefix('/')?;
            Some((*folder, rest.split_once('/')?.0))
        });
        if let Some((folder, target)) = inside {
            let root = join(&package, &format!("{folder}/{target}/main.rs"));
            return self.sources.exists(&root).then_some(root);
        }
        let (folder, _) = split(relative);
        let top_module = relative
            .strip_prefix("src/")
            .and_then(|rest| rest.split(['/', '.']).next());
        match top_module {
            Some(name) if !folder.is_empty() => self
                .owner(&join(&package, "src"), name)
                .or_else(|| self.library(&package)),
            _ => self.library(&package),
        }
    }

    fn library(&mut self, package: &str) -> Option<String> {
        ["src/lib.rs", "src/main.rs", "lib.rs", "main.rs"]
            .iter()
            .map(|file| join(package, file))
            .find(|file| self.sources.exists(file))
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
