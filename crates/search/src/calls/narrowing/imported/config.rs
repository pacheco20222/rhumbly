//! Bounded, hash-verified reads of repository configuration files (`tsconfig.json`,
//! `jsconfig.json`, `package.json`) for import resolution.

use super::cache::LookupError;
use crate::calls::state::State;
use rhumbly_adapters::cargo_paths::{CargoManifest, CrateMap};
use rhumbly_store::{
    FileRecord, GoModule, GoModules, MAX_CONFIG_BYTES, MAX_CONFIG_READS, PackageManifest, TsConfig,
    parse_go_mod, parse_package_json, parse_tsconfig,
};
use rhumbly_workspace::open_regular_file;
use std::{collections::BTreeMap, io::Read, mem::size_of, path::Path, rc::Rc};

const MAX_CARGO_MANIFESTS: usize = 512;

pub(super) enum PackageEntry {
    Unique(Rc<PackageManifest>),
    Ambiguous,
}

#[derive(Default)]
pub(super) struct ConfigCache {
    reads: usize,
    tsconfigs: BTreeMap<String, Option<Rc<TsConfig>>>,
    /// `None` = not yet scanned; `Some(None)` = cap/memory hit; `Some(Some(map))` = built.
    packages: Option<Option<BTreeMap<String, PackageEntry>>>,
    go_modules: Option<Option<Rc<GoModules>>>,
    crate_map: Option<Rc<CrateMap>>,
}

impl ConfigCache {
    pub(super) fn tsconfig(
        &mut self,
        state: &mut State<'_, '_>,
        path: &str,
    ) -> Result<Option<Rc<TsConfig>>, LookupError> {
        if state.stopped() {
            return Err(LookupError::Aborted);
        }
        if let Some(cached) = self.tsconfigs.get(path) {
            return Ok(cached.clone());
        }
        let parsed = match read_verified_config(
            state.ground.files.root(),
            &state.snapshot.files,
            path,
            &mut self.reads,
        ) {
            ReadOutcome::Bytes(bytes) => parse_tsconfig(&bytes).map(Rc::new),
            ReadOutcome::Unavailable => None,
            ReadOutcome::CapHit => return Err(LookupError::Aborted),
        };
        let bytes = tsconfig_bytes(path, parsed.as_deref());
        if !state.charge_lookup(bytes) {
            return Err(LookupError::Aborted);
        }
        self.tsconfigs.insert(path.to_owned(), parsed.clone());
        Ok(parsed)
    }

    pub(super) fn package_for(
        &mut self,
        state: &mut State<'_, '_>,
        name: &str,
    ) -> Result<Option<Rc<PackageManifest>>, LookupError> {
        if state.stopped() {
            return Err(LookupError::Aborted);
        }
        if self.packages.is_none() {
            let built = self.build_packages(state)?;
            self.packages = Some(built);
        }
        let Some(Some(map)) = self.packages.as_ref() else {
            return Ok(None);
        };
        Ok(match map.get(name) {
            Some(PackageEntry::Unique(manifest)) => Some(Rc::clone(manifest)),
            _ => None,
        })
    }

    fn build_packages(
        &mut self,
        state: &mut State<'_, '_>,
    ) -> Result<Option<BTreeMap<String, PackageEntry>>, LookupError> {
        let mut map: BTreeMap<String, PackageEntry> = BTreeMap::new();
        let mut total_bytes = 0usize;
        for index in 0..state.snapshot.files.len() {
            if state.stopped() {
                return Err(LookupError::Aborted);
            }
            let record = &state.snapshot.files[index];
            let path = record.path.as_str();
            if !is_repo_package_json(path) {
                continue;
            }
            let root = state.ground.files.root();
            let bytes = match read_verified_record(root, record, &mut self.reads) {
                ReadOutcome::Bytes(bytes) => bytes,
                ReadOutcome::Unavailable => continue,
                ReadOutcome::CapHit => return Ok(None),
            };
            let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
            let Some((pkg_name, manifest)) = parse_package_json(dir, &bytes) else {
                continue;
            };
            total_bytes = total_bytes.saturating_add(package_entry_bytes(&pkg_name, &manifest));
            match map.get_mut(&pkg_name) {
                Some(entry) => *entry = PackageEntry::Ambiguous,
                None => {
                    map.insert(pkg_name, PackageEntry::Unique(Rc::new(manifest)));
                }
            }
        }
        if !state.charge_lookup(total_bytes) {
            return Err(LookupError::Aborted);
        }
        Ok(Some(map))
    }

    pub(super) fn go_modules(
        &mut self,
        state: &mut State<'_, '_>,
    ) -> Result<Option<Rc<GoModules>>, LookupError> {
        if state.stopped() {
            return Err(LookupError::Aborted);
        }
        if self.go_modules.is_none() {
            let built = self.build_go_modules(state)?;
            self.go_modules = Some(built);
        }
        Ok(self.go_modules.as_ref().and_then(Clone::clone))
    }

    /// The `Cargo.toml` files of the generation. One that cannot be read is kept as unreadable.
    pub(super) fn crate_map(
        &mut self,
        state: &mut State<'_, '_>,
    ) -> Result<Rc<CrateMap>, LookupError> {
        if let Some(map) = &self.crate_map {
            return Ok(Rc::clone(map));
        }
        let mut crates = BTreeMap::new();
        let mut total = 0usize;
        for index in 0..state.snapshot.files.len() {
            if state.stopped() {
                return Err(LookupError::Aborted);
            }
            let record = &state.snapshot.files[index];
            let path = record.path.as_str();
            if path != "Cargo.toml" && !path.ends_with("/Cargo.toml") {
                continue;
            }
            let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
            let folder = folder.to_owned();
            let read = (crates.len() < MAX_CARGO_MANIFESTS)
                .then(|| read_verified_record(state.ground.files.root(), record, &mut 0));
            let manifest = match read {
                Some(ReadOutcome::Bytes(bytes)) => {
                    total = total.saturating_add(bytes.len());
                    CargoManifest::parse(&bytes)
                }
                _ => None,
            };
            crates.insert(folder, manifest);
        }
        if !state.charge_lookup(total) {
            return Err(LookupError::Aborted);
        }
        let map = Rc::new(CrateMap::new(crates));
        self.crate_map = Some(Rc::clone(&map));
        Ok(map)
    }

    fn build_go_modules(
        &mut self,
        state: &mut State<'_, '_>,
    ) -> Result<Option<Rc<GoModules>>, LookupError> {
        let mut modules = Vec::new();
        let mut all_mod_dirs = Vec::new();
        for index in 0..state.snapshot.files.len() {
            if state.stopped() {
                return Err(LookupError::Aborted);
            }
            let record = &state.snapshot.files[index];
            let path = record.path.as_str();
            if path != "go.mod" && !path.ends_with("/go.mod") {
                continue;
            }
            let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir).to_owned();
            all_mod_dirs.push(dir.clone());
            let root = state.ground.files.root();
            let bytes = match read_verified_record(root, record, &mut self.reads) {
                ReadOutcome::Bytes(bytes) => bytes,
                ReadOutcome::Unavailable => continue,
                ReadOutcome::CapHit => return Ok(None),
            };
            if let Some(module_path) = parse_go_mod(&bytes) {
                modules.push(GoModule { dir, module_path });
            }
        }
        let result = GoModules {
            modules,
            all_mod_dirs,
        };
        let bytes = go_modules_bytes(&result);
        if !state.charge_lookup(bytes) {
            return Err(LookupError::Aborted);
        }
        Ok(Some(Rc::new(result)))
    }
}

enum ReadOutcome {
    Bytes(Vec<u8>),
    Unavailable,
    CapHit,
}

fn read_verified_config(
    root: &Path,
    files: &[FileRecord],
    path: &str,
    reads: &mut usize,
) -> ReadOutcome {
    let Ok(index) = files.binary_search_by(|file| file.path.as_str().cmp(path)) else {
        return ReadOutcome::Unavailable;
    };
    read_verified_record(root, &files[index], reads)
}

fn read_verified_record(root: &Path, record: &FileRecord, reads: &mut usize) -> ReadOutcome {
    let Some(expected) = record.content_hash else {
        return ReadOutcome::Unavailable;
    };
    if record.size > MAX_CONFIG_BYTES {
        return ReadOutcome::Unavailable;
    }
    if *reads >= MAX_CONFIG_READS {
        return ReadOutcome::CapHit;
    }
    *reads += 1;
    let Ok(Some(file)) = open_regular_file(root, &record.path) else {
        return ReadOutcome::Unavailable;
    };
    let mut buffer = Vec::new();
    if file
        .take(record.size.saturating_add(1))
        .read_to_end(&mut buffer)
        .is_err()
    {
        return ReadOutcome::Unavailable;
    }
    if u64::try_from(buffer.len()) != Ok(record.size)
        || blake3::hash(&buffer).as_bytes() != expected.as_bytes()
    {
        return ReadOutcome::Unavailable;
    }
    ReadOutcome::Bytes(buffer)
}

fn is_repo_package_json(path: &str) -> bool {
    (path == "package.json" || path.ends_with("/package.json"))
        && !path.split('/').any(|seg| seg == "node_modules")
}

fn tsconfig_bytes(path: &str, cfg: Option<&TsConfig>) -> usize {
    size_of::<(String, Option<Rc<TsConfig>>)>()
        + path.len()
        + cfg.map_or(0, |cfg| {
            size_of::<TsConfig>()
                + cfg.extends.as_ref().map_or(0, String::len)
                + cfg.base_url.as_ref().map_or(0, String::len)
                + cfg.paths.as_ref().map_or(0, |paths| {
                    paths
                        .iter()
                        .map(|(k, vals)| {
                            size_of::<(String, Vec<String>)>()
                                + k.len()
                                + vals
                                    .iter()
                                    .map(|v| size_of::<String>() + v.len())
                                    .sum::<usize>()
                        })
                        .sum()
                })
        })
}

fn package_entry_bytes(name: &str, manifest: &PackageManifest) -> usize {
    size_of::<(String, PackageEntry)>()
        + name.len()
        + size_of::<PackageManifest>()
        + manifest.dir.len()
        + manifest.source.as_ref().map_or(0, String::len)
        + manifest.types.as_ref().map_or(0, String::len)
        + manifest.module.as_ref().map_or(0, String::len)
        + manifest.main.as_ref().map_or(0, String::len)
}

fn go_modules_bytes(go: &GoModules) -> usize {
    size_of::<GoModules>()
        + go.modules
            .iter()
            .map(|m| size_of::<GoModule>() + m.dir.len() + m.module_path.len())
            .sum::<usize>()
        + go.all_mod_dirs
            .iter()
            .map(|d| size_of::<String>() + d.len())
            .sum::<usize>()
}
