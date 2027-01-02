use super::config::ConfigCache;
use crate::calls::state::State;
use rhumbly_adapters::{cargo_paths::CrateMap, rust_modules::FileFacts};
use rhumbly_core::RelativePath;
use rhumbly_store::{
    GoModules, ImportMemo, ImportNames, PackageManifest, StoreError, StoredImportName, TsConfig,
};
use std::{collections::BTreeMap, mem::size_of, rc::Rc};

const FILE_CACHE_CAP: usize = 4096;
const IMPORT_CACHE_CAP: usize = 1024;

pub(in crate::calls::narrowing) enum LookupError {
    Aborted,
    Store(StoreError),
}

/// Per-query cache for pinned file existence, stored `import_name` rows, and verified configs.
#[derive(Default)]
pub(in crate::calls) struct ImportCache {
    file_exists: BTreeMap<String, bool>,
    import_names: BTreeMap<RelativePath, Option<Rc<ImportNames>>>,
    configs: ConfigCache,
    pub(super) memo: ImportMemo,
    /// What module path resolution has read of each Rust file.
    pub(in crate::calls::narrowing) rust_files: BTreeMap<String, Rc<FileFacts>>,
}

impl ImportCache {
    pub(in crate::calls::narrowing) fn file_exists(
        &mut self,
        state: &mut State<'_, '_>,
        path: &str,
    ) -> Result<bool, LookupError> {
        if state.stopped() {
            return Err(LookupError::Aborted);
        }
        if let Some(&exists) = self.file_exists.get(path) {
            return Ok(exists);
        }
        let found = state
            .guard(state.snapshot.has_file(path))
            .map_err(LookupError::Store)?
            .ok_or(LookupError::Aborted)?;
        if !state.charge_lookup(size_of::<(String, bool)>() + path.len()) {
            return Err(LookupError::Aborted);
        }
        if self.file_exists.len() < FILE_CACHE_CAP {
            self.file_exists.insert(path.to_owned(), found);
        }
        Ok(found)
    }

    pub(in crate::calls::narrowing) fn import_names(
        &mut self,
        state: &mut State<'_, '_>,
        path: &RelativePath,
    ) -> Result<Option<Rc<ImportNames>>, LookupError> {
        if state.stopped() {
            return Err(LookupError::Aborted);
        }
        if let Some(cached) = self.import_names.get(path) {
            return Ok(cached.clone());
        }
        let loaded = state
            .guard(state.snapshot.import_names(path))
            .map_err(LookupError::Store)?
            .ok_or(LookupError::Aborted)?;
        let bytes = import_names_bytes(path, loaded.as_ref());
        if !state.charge_lookup(bytes) {
            return Err(LookupError::Aborted);
        }
        let entry = loaded.map(Rc::new);
        if self.import_names.len() < IMPORT_CACHE_CAP {
            self.import_names.insert(path.clone(), entry.clone());
        }
        Ok(entry)
    }

    pub(super) fn tsconfig(
        &mut self,
        state: &mut State<'_, '_>,
        path: &str,
    ) -> Result<Option<Rc<TsConfig>>, LookupError> {
        self.configs.tsconfig(state, path)
    }

    pub(super) fn package_for(
        &mut self,
        state: &mut State<'_, '_>,
        name: &str,
    ) -> Result<Option<Rc<PackageManifest>>, LookupError> {
        self.configs.package_for(state, name)
    }

    pub(in crate::calls::narrowing) fn crate_map(
        &mut self,
        state: &mut State<'_, '_>,
    ) -> Result<Rc<CrateMap>, LookupError> {
        self.configs.crate_map(state)
    }

    pub(super) fn go_modules(
        &mut self,
        state: &mut State<'_, '_>,
    ) -> Result<Option<Rc<GoModules>>, LookupError> {
        self.configs.go_modules(state)
    }
}

fn import_names_bytes(path: &RelativePath, data: Option<&ImportNames>) -> usize {
    size_of::<(RelativePath, Option<Rc<ImportNames>>)>()
        + path.as_str().len()
        + data.map_or(0, |imports| {
            size_of::<ImportNames>()
                + imports
                    .rows
                    .iter()
                    .map(|row| {
                        size_of::<StoredImportName>()
                            + row.local.as_ref().map_or(0, String::len)
                            + row.exported.as_ref().map_or(0, String::len)
                            + row.imported.len()
                            + row.module.as_ref().map_or(0, String::len)
                    })
                    .sum::<usize>()
        })
}
