//! Which crate of this repository a name in Rust code stands for.
//!
//! A crate name is evidence only when a Cargo manifest declares it.

mod manifest;

pub use manifest::CargoManifest;
use manifest::{Dependency, identifier};
use std::collections::{BTreeMap, BTreeSet};

/// The manifests of one generation by folder, `""` for the root. None marks a manifest that
/// could not be read or parsed.
#[derive(Default)]
pub struct CrateMap {
    crates: BTreeMap<String, Option<CargoManifest>>,
}

/// What a name written as the first segment of a path stands for.
#[derive(Debug)]
pub(crate) enum Called {
    /// Not the name of a crate that this repository or the caller's manifest declares.
    NoCrate,
    /// A dependency from outside the repository.
    Outside,
    /// The crate in this folder.
    Folder(String),
    /// A crate, but nothing proves which.
    Unknown,
}

impl CrateMap {
    pub fn new(crates: BTreeMap<String, Option<CargoManifest>>) -> Self {
        Self { crates }
    }

    /// The crate that `name` stands for in `caller`.
    pub(crate) fn called(&self, caller: &str, name: &str) -> Called {
        let own = self.folder(caller);
        let manifest = own.and_then(|folder| self.crates.get(folder));
        if let (Some(folder), Some(Some(manifest))) = (own, manifest) {
            for dependency in &manifest.dependencies {
                let dependency = self.inherited(folder, dependency);
                if let Some(home) = self.dependency(folder, &dependency, name) {
                    return home;
                }
            }
            if manifest.code_name().as_deref() == Some(name) {
                return Called::Folder(folder.to_owned());
            }
        }
        let named: BTreeSet<String> = self
            .crates
            .iter()
            .filter(|(_, manifest)| {
                manifest
                    .as_ref()
                    .and_then(CargoManifest::code_name)
                    .as_deref()
                    == Some(name)
            })
            .map(|(folder, _)| folder.clone())
            .collect();
        if named.is_empty() {
            Called::NoCrate
        } else if matches!(manifest, Some(None)) {
            Called::Unknown
        } else {
            only(named)
        }
    }

    /// A workspace dependency is declared by a manifest above the one that uses it.
    fn inherited(&self, folder: &str, dependency: &Dependency) -> Dependency {
        if !dependency.inherited {
            return dependency.clone();
        }
        std::iter::successors(Some(folder), |folder| parent(folder))
            .filter_map(|above| Some((above, self.crates.get(above)?.as_ref()?)))
            .find_map(|(above, manifest)| {
                let declared = manifest
                    .workspace_dependencies
                    .iter()
                    .find(|declared| declared.key == dependency.key)?;
                let mut declared = declared.clone();
                declared.path = declared.path.and_then(|path| joined(above, &path));
                // The path is already from the repository root.
                declared.inherited = true;
                Some(declared)
            })
            .unwrap_or_else(|| dependency.clone())
    }

    /// `Some` when this dependency is the one called `name`.
    fn dependency(&self, folder: &str, dependency: &Dependency, name: &str) -> Option<Called> {
        let package = dependency.package.as_ref().unwrap_or(&dependency.key);
        let local = dependency.path.as_ref().and_then(|path| {
            if dependency.inherited {
                Some(path.clone())
            } else {
                joined(folder, path)
            }
        });
        let mut members: BTreeSet<&String> = self
            .crates
            .iter()
            .filter(|(_, manifest)| {
                manifest.as_ref().and_then(|found| found.package.as_ref()) == Some(package)
            })
            .map(|(folder, _)| folder)
            .collect();
        if let Some(local) = &local
            && members.contains(local)
        {
            members.retain(|member| *member == local);
        }
        let library = members
            .first()
            .and_then(|member| self.crates.get(*member)?.as_ref()?.code_name());
        let called = match (&dependency.package, library) {
            (None, Some(library)) => library,
            _ => identifier(&dependency.key),
        };
        if called != name {
            return None;
        }
        if !members.is_empty() {
            return Some(only(members.into_iter().cloned().collect()));
        }
        // A local crate whose manifest cannot be read is not an outside one.
        let unreadable = local.is_some_and(|local| matches!(self.crates.get(&local), Some(None)));
        Some(if unreadable {
            Called::Unknown
        } else {
            Called::Outside
        })
    }

    /// The folder of the nearest manifest above `path`.
    pub(crate) fn folder(&self, path: &str) -> Option<&str> {
        std::iter::successors(parent(path), |folder| parent(folder))
            .find_map(|folder| self.crates.get_key_value(folder))
            .map(|(folder, _)| folder.as_str())
    }
}

/// Two crates that fit equally prove neither.
fn only(folders: BTreeSet<String>) -> Called {
    let mut folders = folders.into_iter();
    match (folders.next(), folders.next()) {
        (Some(folder), None) => Called::Folder(folder),
        _ => Called::Unknown,
    }
}

/// `""` is the parent of a top-level name and has none itself.
fn parent(path: &str) -> Option<&str> {
    (!path.is_empty()).then(|| path.rsplit_once('/').map_or("", |(parent, _)| parent))
}

/// `relative` from `folder`, or None when it leaves the repository.
fn joined(folder: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}
