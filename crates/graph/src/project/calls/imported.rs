//! Import-bound call resolution for graph projection, sharing `rhumbly_store::resolve_import_call`.

use super::super::nodes::{LookupIndex, SymbolEntry};
use super::config::GraphConfigCache;
use rhumbly_adapters::{
    cargo_paths::CrateMap,
    rust_modules::{FileFacts, UseRow},
};
use rhumbly_core::{Language, PlainScope, ReferenceKind, RelativePath, SymbolKind};
use rhumbly_store::{
    CallSnapshot, GoModules, ImportLookup, ImportMemo, ImportNames, PackageManifest, StoreError,
    StoredReference, TsConfig, is_go_package_file, resolve_go_import_call,
    resolve_import_call_once, select_imported_definition,
};
use std::{collections::BTreeMap, path::Path, rc::Rc};

const IMPORT_CACHE_CAP: usize = 4096;

pub(super) struct ImportResolver<'a, 'db> {
    snapshot: &'a CallSnapshot<'db>,
    workspace_root: Option<&'a Path>,
    cache: BTreeMap<RelativePath, Option<Rc<ImportNames>>>,
    configs: GraphConfigCache,
    memo: ImportMemo,
    rust_files: BTreeMap<String, Rc<FileFacts>>,
    by_path: Option<BTreeMap<RelativePath, Vec<usize>>>,
}

impl<'a, 'db> ImportResolver<'a, 'db> {
    pub(super) fn new(snapshot: &'a CallSnapshot<'db>, workspace_root: Option<&'a Path>) -> Self {
        Self {
            snapshot,
            workspace_root,
            cache: BTreeMap::new(),
            configs: GraphConfigCache::default(),
            memo: ImportMemo::default(),
            rust_files: BTreeMap::new(),
            by_path: None,
        }
    }

    pub(super) fn names(
        &mut self,
        path: &RelativePath,
    ) -> Result<Option<Rc<ImportNames>>, StoreError> {
        self.import_names(path)
    }

    pub(super) fn has_file(&self, path: &str) -> Result<bool, StoreError> {
        self.snapshot.has_file(path)
    }

    /// What module path resolution needs from one Rust file.
    pub(super) fn facts(
        &mut self,
        path: &str,
        symbols: &[SymbolEntry],
    ) -> Result<Rc<FileFacts>, StoreError> {
        if let Some(facts) = self.rust_files.get(path) {
            return Ok(Rc::clone(facts));
        }
        let by_path = self.by_path.get_or_insert_with(|| {
            let mut by_path: BTreeMap<RelativePath, Vec<usize>> = BTreeMap::new();
            for (index, symbol) in symbols.iter().enumerate() {
                if symbol.language == Language::Rust {
                    by_path.entry(symbol.path.clone()).or_default().push(index);
                }
            }
            by_path
        });
        let Ok(relative) = RelativePath::new(path) else {
            return Ok(Rc::default());
        };
        let indexes = by_path.get(&relative).cloned().unwrap_or_default();
        let imports = self.import_names(&relative)?;
        let uses = imports.iter().flat_map(|imports| &imports.rows);
        let uses = uses.filter_map(|row| {
            Some(UseRow {
                local: row.local.clone(),
                imported: row.imported.clone(),
                module: row.module.clone()?,
                start: row.range.start(),
            })
        });
        let definitions = indexes.iter().filter_map(|&index| {
            let symbol = &symbols[index];
            let range = symbol.range?;
            Some((
                symbol.kind,
                symbol.name.as_str(),
                symbol.container.as_deref(),
                range.start(),
                range.end(),
            ))
        });
        let facts = Rc::new(FileFacts::new(definitions, uses.collect()));
        self.rust_files.insert(path.to_owned(), Rc::clone(&facts));
        Ok(facts)
    }

    pub(super) fn crate_map(&mut self) -> Rc<CrateMap> {
        self.configs
            .crate_map(self.workspace_root, &self.snapshot.files)
    }

    pub(super) fn targets<'s>(
        &mut self,
        language: Language,
        reference: &StoredReference,
        call_path: &RelativePath,
        candidates: &[usize],
        symbols: &'s [SymbolEntry],
        lookup: &LookupIndex,
    ) -> Result<Option<Vec<&'s SymbolEntry>>, StoreError> {
        if reference.kind != ReferenceKind::Call {
            return Ok(None);
        }
        let Some(ordinal) = reference.import_ordinal else {
            return Ok(None);
        };
        if language == Language::Go {
            return self.go_targets(reference, call_path, ordinal, candidates, symbols, lookup);
        }
        let mut memo = std::mem::take(&mut self.memo);
        let resolved = resolve_import_call_once(
            self,
            &mut memo,
            language,
            call_path,
            reference.receiver,
            &reference.name,
            ordinal,
        );
        self.memo = memo;
        let Some(resolved) = resolved? else {
            return Ok(None);
        };
        let target = select_imported_definition(
            &resolved,
            &reference.name,
            candidates.iter().map(|&index| &symbols[index]),
            |symbol| {
                (
                    &symbol.path,
                    symbol.container.as_deref(),
                    &symbol.name,
                    symbol.kind,
                    symbol.name_range,
                )
            },
        );
        Ok(target.map(|symbol| vec![symbol]))
    }

    fn go_targets<'s>(
        &mut self,
        reference: &StoredReference,
        call_path: &RelativePath,
        ordinal: u32,
        candidates: &[usize],
        symbols: &'s [SymbolEntry],
        lookup: &LookupIndex,
    ) -> Result<Option<Vec<&'s SymbolEntry>>, StoreError> {
        let Some(resolved) = resolve_go_import_call(self, call_path, reference.receiver, ordinal)?
        else {
            return Ok(None);
        };
        if go_package_declares(lookup, symbols, call_path, &resolved.local_pkg) {
            return Ok(None);
        }
        if let Some(type_name) = reference.receiver_type.as_deref() {
            let methods: Vec<&SymbolEntry> = candidates
                .iter()
                .map(|&index| &symbols[index])
                .filter(|symbol| {
                    symbol.kind == SymbolKind::Method
                        && symbol.container.as_deref() == Some(type_name)
                        && is_go_package_file(&symbol.path, &resolved.target_dir)
                })
                .collect();
            return Ok((!methods.is_empty()).then_some(methods));
        }
        let mut reached = candidates
            .iter()
            .map(|&index| &symbols[index])
            .filter(|symbol| {
                symbol.kind == SymbolKind::Function
                    && symbol.container.is_none()
                    && is_go_package_file(&symbol.path, &resolved.target_dir)
            });
        let Some(target) = reached.next() else {
            return Ok(None);
        };
        if reached.next().is_some() {
            return Ok(None);
        }
        let shared = lookup
            .go_declarations
            .get(&reference.name)
            .into_iter()
            .flatten()
            .any(|&index| is_go_package_file(&symbols[index].path, &resolved.target_dir));
        Ok((!shared).then(|| vec![target]))
    }
}

fn go_package_declares(
    lookup: &LookupIndex,
    symbols: &[SymbolEntry],
    call_path: &RelativePath,
    name: &str,
) -> bool {
    let other = lookup
        .go_declarations
        .get(name)
        .into_iter()
        .flatten()
        .any(|&index| PlainScope::Package.reaches(call_path, &symbols[index].path));
    if other {
        return true;
    }
    lookup
        .invocable_by_name
        .get(&(Language::Go, name.to_owned()))
        .into_iter()
        .flatten()
        .any(|&index| {
            let symbol = &symbols[index];
            symbol.container.is_none() && PlainScope::Package.reaches(call_path, &symbol.path)
        })
}

impl ImportLookup for ImportResolver<'_, '_> {
    type Error = StoreError;

    fn file_exists(&mut self, path: &str) -> Result<bool, Self::Error> {
        self.snapshot.has_file(path)
    }

    fn import_names(
        &mut self,
        path: &RelativePath,
    ) -> Result<Option<Rc<ImportNames>>, Self::Error> {
        if let Some(cached) = self.cache.get(path) {
            return Ok(cached.clone());
        }
        let loaded = self.snapshot.import_names(path)?.map(Rc::new);
        if self.cache.len() < IMPORT_CACHE_CAP {
            self.cache.insert(path.clone(), loaded.clone());
        }
        Ok(loaded)
    }

    fn tsconfig(&mut self, path: &str) -> Result<Option<Rc<TsConfig>>, Self::Error> {
        Ok(self
            .configs
            .tsconfig(self.workspace_root, &self.snapshot.files, path))
    }

    fn package_for(&mut self, name: &str) -> Result<Option<Rc<PackageManifest>>, Self::Error> {
        Ok(self
            .configs
            .package_for(self.workspace_root, &self.snapshot.files, name))
    }

    fn go_modules(&mut self) -> Result<Option<Rc<GoModules>>, Self::Error> {
        Ok(self
            .configs
            .go_modules(self.workspace_root, &self.snapshot.files))
    }
}
