//! Bounded, hash-verified reads of repository configuration files for graph import projection.

use rhumbly_adapters::cargo_paths::{CargoManifest, CrateMap};
use rhumbly_store::{
    FileRecord, GoModule, GoModules, MAX_CONFIG_BYTES, MAX_CONFIG_READS, PackageManifest, TsConfig,
    parse_go_mod, parse_package_json, parse_tsconfig,
};
use rhumbly_workspace::open_regular_file;
use std::{collections::BTreeMap, io::Read, path::Path, rc::Rc};

const MAX_CARGO_MANIFESTS: usize = 512;

pub(super) enum PackageEntry {
    Unique(Rc<PackageManifest>),
    Ambiguous,
}

#[derive(Default)]
pub(super) struct GraphConfigCache {
    reads: usize,
    tsconfigs: BTreeMap<String, Option<Rc<TsConfig>>>,
    packages: Option<Option<BTreeMap<String, PackageEntry>>>,
    go_modules: Option<Option<Rc<GoModules>>>,
    crate_map: Option<Rc<CrateMap>>,
}

impl GraphConfigCache {
    pub(super) fn tsconfig(
        &mut self,
        root: Option<&Path>,
        files: &[FileRecord],
        path: &str,
    ) -> Option<Rc<TsConfig>> {
        let root = root?;
        if let Some(cached) = self.tsconfigs.get(path) {
            return cached.clone();
        }
        let parsed = match read_verified_config(root, files, path, &mut self.reads) {
            ReadOutcome::Bytes(bytes) => parse_tsconfig(&bytes).map(Rc::new),
            ReadOutcome::Unavailable | ReadOutcome::CapHit => None,
        };
        self.tsconfigs.insert(path.to_owned(), parsed.clone());
        parsed
    }

    pub(super) fn package_for(
        &mut self,
        root: Option<&Path>,
        files: &[FileRecord],
        name: &str,
    ) -> Option<Rc<PackageManifest>> {
        let root = root?;
        if self.packages.is_none() {
            self.packages = Some(self.build_packages(root, files));
        }
        let Some(Some(map)) = self.packages.as_ref() else {
            return None;
        };
        match map.get(name) {
            Some(PackageEntry::Unique(manifest)) => Some(Rc::clone(manifest)),
            _ => None,
        }
    }

    fn build_packages(
        &mut self,
        root: &Path,
        files: &[FileRecord],
    ) -> Option<BTreeMap<String, PackageEntry>> {
        let mut map: BTreeMap<String, PackageEntry> = BTreeMap::new();
        for record in files {
            let path = record.path.as_str();
            if !is_repo_package_json(path) {
                continue;
            }
            let bytes = match read_verified_record(root, record, &mut self.reads) {
                ReadOutcome::Bytes(bytes) => bytes,
                ReadOutcome::Unavailable => continue,
                ReadOutcome::CapHit => return None,
            };
            let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
            let Some((pkg_name, manifest)) = parse_package_json(dir, &bytes) else {
                continue;
            };
            match map.get_mut(&pkg_name) {
                Some(entry) => *entry = PackageEntry::Ambiguous,
                None => {
                    map.insert(pkg_name, PackageEntry::Unique(Rc::new(manifest)));
                }
            }
        }
        Some(map)
    }

    /// The `Cargo.toml` files of the generation. One that cannot be read is kept as unreadable.
    pub(super) fn crate_map(&mut self, root: Option<&Path>, files: &[FileRecord]) -> Rc<CrateMap> {
        let map = self.crate_map.get_or_insert_with(|| {
            let manifests = files.iter().filter(|record| {
                let path = record.path.as_str();
                path == "Cargo.toml" || path.ends_with("/Cargo.toml")
            });
            let crates = manifests.enumerate().map(|(index, record)| {
                let path = record.path.as_str();
                let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
                let read = root
                    .filter(|_| index < MAX_CARGO_MANIFESTS)
                    .map(|root| read_verified_record(root, record, &mut 0));
                let manifest = match read {
                    Some(ReadOutcome::Bytes(bytes)) => CargoManifest::parse(&bytes),
                    _ => None,
                };
                (folder.to_owned(), manifest)
            });
            Rc::new(CrateMap::new(crates.collect()))
        });
        Rc::clone(map)
    }

    pub(super) fn go_modules(
        &mut self,
        root: Option<&Path>,
        files: &[FileRecord],
    ) -> Option<Rc<GoModules>> {
        let root = root?;
        if self.go_modules.is_none() {
            self.go_modules = Some(self.build_go_modules(root, files));
        }
        self.go_modules.as_ref().and_then(Clone::clone)
    }

    fn build_go_modules(&mut self, root: &Path, files: &[FileRecord]) -> Option<Rc<GoModules>> {
        let mut modules = Vec::new();
        let mut all_mod_dirs = Vec::new();
        for record in files {
            let path = record.path.as_str();
            if path != "go.mod" && !path.ends_with("/go.mod") {
                continue;
            }
            let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir).to_owned();
            all_mod_dirs.push(dir.clone());
            let bytes = match read_verified_record(root, record, &mut self.reads) {
                ReadOutcome::Bytes(bytes) => bytes,
                ReadOutcome::Unavailable => continue,
                ReadOutcome::CapHit => return None,
            };
            if let Some(module_path) = parse_go_mod(&bytes) {
                modules.push(GoModule { dir, module_path });
            }
        }
        Some(Rc::new(GoModules {
            modules,
            all_mod_dirs,
        }))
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
