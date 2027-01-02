//! Which calls of a name belong to a queried definition, beyond the receiver policies.

use super::{
    Owners, Selection, TargetCache, folds_case, imported::LookupError, last_segment, module_path,
    module_qualifier, narrow, path_qualifier_allows, policy::Targets, same,
};
use crate::calls::state::State;
use rhumbly_adapters::rust_modules::is_type_path;
use rhumbly_core::{Certainty, Language, ReceiverKind, RelativePath, SymbolKind};
use rhumbly_store::{CallDefinition, CallReference, DefinitionScan, StoreError, StoredReference};
use std::rc::Rc;

/// Whether the path written at a call admits `definition`: its container, or for Rust a module
/// path to a free definition.
pub(in crate::calls) fn qualifier_admits(
    reference: &StoredReference,
    definition: &CallDefinition,
    language: Language,
) -> bool {
    path_qualifier_allows(
        reference.receiver,
        reference.qualifier.as_deref(),
        definition.symbol.container.as_deref(),
        folds_case(language),
    ) || module_qualifier(reference, language)
        .is_some_and(|qualifier| module_path::admissible(qualifier, definition))
}

/// Whether evidence ties a call that the queried definition does not get to another one.
pub(in crate::calls) fn proven_elsewhere(
    state: &mut State<'_, '_>,
    owners: &mut Owners,
    row: &CallReference,
    language: Language,
    scan: &DefinitionScan,
) -> Result<bool, StoreError> {
    let reference = &row.reference;
    if reference.receiver == ReceiverKind::Path
        && scan
            .definitions
            .iter()
            .any(|definition| qualifier_admits(reference, definition, language))
    {
        return Ok(true);
    }
    let enclosing = row.enclosing.as_ref();
    let policy = narrow(
        state,
        owners,
        reference,
        &row.path,
        language,
        enclosing,
        Some(scan),
    )?;
    Ok(policy.targets.labels().0 != Certainty::Candidate && policy.reaches_any(scan))
}

/// A call site as the renaming helpers need it.
pub(in crate::calls) struct Site<'a> {
    pub(in crate::calls) reference: &'a StoredReference,
    pub(in crate::calls) path: &'a RelativePath,
    pub(in crate::calls) language: Language,
    pub(in crate::calls) enclosing: Option<&'a CallDefinition>,
}

impl<'a> From<&'a CallReference> for Site<'a> {
    fn from(row: &'a CallReference) -> Self {
        Self {
            reference: &row.reference,
            path: &row.path,
            language: row.language,
            enclosing: row.enclosing.as_ref(),
        }
    }
}

/// The targets of a call through an import rename of `name`: only what the import itself shows.
pub(in crate::calls) fn through_alias(
    state: &mut State<'_, '_>,
    owners: &mut Owners,
    site: &Site<'_>,
    name: &str,
    scan: &DefinitionScan,
) -> Result<Option<Selection<'static>>, StoreError> {
    let mut reference = site.reference.clone();
    reference.name = name.to_owned();
    let selection = narrow(
        state,
        owners,
        &reference,
        site.path,
        site.language,
        site.enclosing,
        Some(scan),
    )?;
    let targets = match selection.targets {
        Targets::Imported { path, name_range } => Targets::Imported { path, name_range },
        Targets::RustDefined {
            file,
            starts,
            imported,
            certain,
        } => Targets::RustDefined {
            file,
            starts,
            imported,
            certain,
        },
        Targets::RustRenamed(qualifier) => Targets::RustRenamed(qualifier),
        _ => return Ok(None),
    };
    Ok(Some(Selection {
        targets,
        arity: selection.arity,
    }))
}

/// The definitions of the imported name and the ones a renamed call reaches, when the import
/// shows at least one.
pub(in crate::calls) fn renamed(
    state: &mut State<'_, '_>,
    owners: &mut Owners,
    cache: &mut TargetCache,
    site: &Site<'_>,
) -> Result<Option<(Rc<DefinitionScan>, Selection<'static>)>, StoreError> {
    if site.reference.import_ordinal.is_none() {
        return Ok(None);
    }
    let Some(name) = original_name(state, owners, site.path, &site.reference.name)? else {
        return Ok(None);
    };
    let Some(scan) = cache.rows(state, &name, site.language)? else {
        return Ok(None);
    };
    let selection = through_alias(state, owners, site, &name, &scan)?;
    Ok(selection
        .filter(|selection| selection.reaches_any(&scan))
        .map(|selection| (scan, selection)))
}

/// What the file's imports call `local` under its own name, when they rename it.
fn original_name(
    state: &mut State<'_, '_>,
    owners: &mut Owners,
    path: &RelativePath,
    local: &str,
) -> Result<Option<String>, StoreError> {
    let imports = match owners.imports.import_names(state, path) {
        Ok(imports) => imports,
        Err(LookupError::Aborted) => return Ok(None),
        Err(LookupError::Store(error)) => return Err(error),
    };
    Ok(imports.and_then(|imports| {
        imports
            .rows
            .iter()
            .find(|row| row.local.as_deref() == Some(local) && row.imported != local)
            .map(|row| row.imported.clone())
            .filter(|name| name != "*")
    }))
}

/// Whether the type written at the call, or declared for its receiver, is not the one that holds
/// `target`, so the call cannot be the queried one.
pub(in crate::calls) fn names_other_type(
    state: &mut State<'_, '_>,
    owners: &mut Owners,
    row: &CallReference,
    target: &CallDefinition,
) -> Result<bool, StoreError> {
    let reference = &row.reference;
    let written = match reference.receiver {
        ReceiverKind::Path => reference.qualifier.as_deref().and_then(last_segment),
        ReceiverKind::Expression => reference.written_type().and_then(last_segment),
        _ => None,
    };
    let Some(written) = written else {
        return Ok(false);
    };
    let holder = target.symbol.container.as_deref().and_then(last_segment);
    let member = matches!(
        target.symbol.kind,
        SymbolKind::Method | SymbolKind::Constructor
    );
    let Some(holder) = holder.filter(|_| member) else {
        // A type path never reaches a free function.
        return Ok(row.language == Language::Rust
            && reference.receiver == ReceiverKind::Path
            && is_type_path(written));
    };
    if same(Some(written), Some(holder), folds_case(row.language)) || generic_parameter(written) {
        return Ok(false);
    }
    let renamed = original_name(state, owners, &row.path, written)?;
    Ok(renamed.as_deref() != Some(holder))
}

/// `T` or `TStore`: a type parameter, which says nothing about the class.
fn generic_parameter(name: &str) -> bool {
    let mut letters = name.chars();
    letters.next() == Some('T') && letters.next().is_none_or(char::is_uppercase)
}
