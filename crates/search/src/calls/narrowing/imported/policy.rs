use super::cache::{ImportCache, LookupError};
use crate::calls::{
    narrowing::{Owners, module_path::targets, policy::Targets},
    state::State,
};
use rhumbly_core::{Language, PlainScope, RelativePath, SymbolKind};
use rhumbly_store::{
    DefinitionScan, GoModules, ImportLookup, ImportNames, PackageManifest, StoreError,
    StoredReference, TsConfig, is_go_package_file, resolve_go_import_call,
    resolve_import_call_once, select_imported_definition,
};
use std::rc::Rc;

struct QueryLookup<'a, 'b, 'db> {
    state: &'a mut State<'b, 'db>,
    cache: &'a mut ImportCache,
}

impl ImportLookup for QueryLookup<'_, '_, '_> {
    type Error = LookupError;

    fn file_exists(&mut self, path: &str) -> Result<bool, Self::Error> {
        self.cache.file_exists(self.state, path)
    }

    fn import_names(
        &mut self,
        path: &RelativePath,
    ) -> Result<Option<Rc<ImportNames>>, Self::Error> {
        self.cache.import_names(self.state, path)
    }

    fn tsconfig(&mut self, path: &str) -> Result<Option<Rc<TsConfig>>, Self::Error> {
        self.cache.tsconfig(self.state, path)
    }

    fn package_for(&mut self, name: &str) -> Result<Option<Rc<PackageManifest>>, Self::Error> {
        self.cache.package_for(self.state, name)
    }

    fn go_modules(&mut self) -> Result<Option<Rc<GoModules>>, Self::Error> {
        self.cache.go_modules(self.state)
    }
}

/// Links an import-bound call to the unique top-level function (or Go imported type method).
/// Any ambiguity, missing data, or resource limit keeps the name matches.
pub(in crate::calls::narrowing) fn policy<'a>(
    state: &mut State<'_, '_>,
    owners: &mut Owners,
    reference: &StoredReference,
    call_path: &RelativePath,
    language: Language,
    scan: Option<&DefinitionScan>,
) -> Result<Targets<'a>, StoreError> {
    let Some((ordinal, scan)) = reference
        .import_ordinal
        .zip(scan.filter(|scan| whole(scan)))
    else {
        return Ok(Targets::Name);
    };
    if language == Language::Rust {
        return rust_use(state, owners, reference, call_path, ordinal);
    }
    if language == Language::Go {
        return go_policy(state, owners, reference, call_path, ordinal, scan);
    }
    let mut memo = std::mem::take(&mut owners.imports.memo);
    let mut lookup = QueryLookup {
        state,
        cache: &mut owners.imports,
    };
    let resolved = resolve_import_call_once(
        &mut lookup,
        &mut memo,
        language,
        call_path,
        reference.receiver,
        &reference.name,
        ordinal,
    );
    owners.imports.memo = memo;
    let resolved = match resolved {
        Ok(Some(path)) => path,
        Ok(None) | Err(LookupError::Aborted) => return Ok(Targets::Name),
        Err(LookupError::Store(error)) => return Err(error),
    };
    let Some(definition) = select_imported_definition(
        &resolved,
        &reference.name,
        &scan.definitions,
        |definition| {
            (
                &definition.symbol.path,
                definition.symbol.container.as_deref(),
                &definition.symbol.name,
                definition.symbol.kind,
                definition.symbol.name_range,
            )
        },
    ) else {
        return Ok(Targets::Name);
    };
    Ok(Targets::Imported {
        path: resolved.path,
        name_range: definition.symbol.name_range,
    })
}

/// A Rust call bound to a `use` declaration reaches what the declared path names: nothing here
/// when it leaves the repository. A renamed call that is queried by its local name keeps the
/// name matches.
fn rust_use<'a>(
    state: &mut State<'_, '_>,
    owners: &mut Owners,
    reference: &StoredReference,
    call_path: &RelativePath,
    ordinal: u32,
) -> Result<Targets<'a>, StoreError> {
    let imports = match owners.imports.import_names(state, call_path) {
        Ok(imports) => imports,
        Err(LookupError::Aborted) => return Ok(Targets::Name),
        Err(LookupError::Store(error)) => return Err(error),
    };
    let row = imports
        .as_deref()
        .and_then(|imports| imports.rows.iter().find(|row| row.ordinal == ordinal));
    let Some((row, module)) = row.and_then(|row| Some((row, row.module.as_deref()?))) else {
        return Ok(Targets::Name);
    };
    if row.imported != reference.name {
        return Ok(Targets::Name);
    }
    let renamed = row.local.as_ref() != Some(&row.imported);
    let qualifier = module.replace("::", ".");
    let place = (call_path, row.range.start());
    let found = targets(state, owners, place, &qualifier, &reference.name)?;
    Ok(match found {
        Some(targets) => targets,
        None if renamed => Targets::RustRenamed(qualifier),
        None => Targets::Name,
    })
}

fn go_policy<'a>(
    state: &mut State<'_, '_>,
    owners: &mut Owners,
    reference: &StoredReference,
    call_path: &RelativePath,
    ordinal: u32,
    scan: &DefinitionScan,
) -> Result<Targets<'a>, StoreError> {
    let mut lookup = QueryLookup {
        state,
        cache: &mut owners.imports,
    };
    let resolved = match resolve_go_import_call(&mut lookup, call_path, reference.receiver, ordinal)
    {
        Ok(Some(resolved)) => resolved,
        Ok(None) | Err(LookupError::Aborted) => return Ok(Targets::Name),
        Err(LookupError::Store(error)) => return Err(error),
    };
    // A package-level declaration of `local_pkg` in another file of the calling folder blocks linking.
    let caller_decls = owners
        .package_names
        .all_files(state, &resolved.local_pkg, Language::Go)?;
    let shadowed_in_package = caller_decls.is_none_or(|files| {
        files
            .iter()
            .any(|path| PlainScope::Package.reaches(call_path, path))
    });
    if shadowed_in_package {
        return Ok(Targets::Name);
    }
    if let Some(type_name) = reference.receiver_type.as_deref() {
        let targets = Targets::GoImportedMethod {
            dir: resolved.target_dir,
            container: type_name.to_owned(),
        };
        let has_method = scan
            .definitions
            .iter()
            .any(|definition| targets.allows(definition));
        return Ok(if has_method { targets } else { Targets::Name });
    }
    let targets = Targets::GoImportedFunc {
        dir: resolved.target_dir.clone(),
    };
    let mut reached = scan
        .definitions
        .iter()
        .filter(|definition| targets.allows(definition));
    if reached.next().is_none() || reached.next().is_some() {
        return Ok(Targets::Name);
    }
    let struct_declared = scan.definitions.iter().any(|definition| {
        definition.symbol.kind == SymbolKind::Struct
            && is_go_package_file(&definition.symbol.path, &resolved.target_dir)
    });
    let others = owners
        .package_names
        .files(state, &reference.name, Language::Go)?;
    let only_function = others.is_some_and(|files| {
        !files
            .iter()
            .any(|path| is_go_package_file(path, &resolved.target_dir))
    });
    if struct_declared || !only_function {
        return Ok(Targets::Name);
    }
    Ok(targets)
}

fn whole(scan: &DefinitionScan) -> bool {
    !scan.cap_hit && scan.omitted_paths == 0 && scan.invalid == 0
}
