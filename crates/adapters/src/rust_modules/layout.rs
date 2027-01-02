//! How Cargo lays out targets and module files.

use super::{Module, Resolver, Sources, join, split, top};

/// Folders whose own `.rs` files are each a crate of their own.
const TARGET_FOLDERS: &[&str] = &["src/bin", "tests", "examples", "benches"];

impl<S: Sources> Resolver<'_, S> {
    pub(super) fn parent(&mut self, module: &Module) -> Option<Module> {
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
    pub(super) fn module_folder(&self, file: &str) -> String {
        let (folder, name) = split(file);
        if matches!(name, "mod.rs" | "lib.rs" | "main.rs") || self.is_target_root(file) {
            folder.to_owned()
        } else {
            join(folder, name.trim_end_matches(".rs"))
        }
    }

    /// The root of the crate that `file` is compiled into.
    pub(super) fn root(&mut self, file: &str) -> Option<String> {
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

    pub(super) fn library(&mut self, package: &str) -> Option<String> {
        ["src/lib.rs", "src/main.rs", "lib.rs", "main.rs"]
            .iter()
            .map(|file| join(package, file))
            .find(|file| self.sources.exists(file))
    }
}
