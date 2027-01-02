//! Calls through an import rename, such as `use a::double as dbl` or `import { add as plus }`.

use super::state::State;
use rhumbly_core::Language;
use rhumbly_store::{CallReference, ImportAliasRow, StoreError};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    mem::size_of,
};

/// Most renaming imports read per language in one query.
const ALIAS_CAP: usize = 20_000;

/// Renaming imports by language and imported name, read once per query.
#[derive(Default)]
pub(super) struct Aliases {
    languages: BTreeMap<Language, BTreeMap<String, Vec<ImportAliasRow>>>,
}

impl Aliases {
    /// The imports that rename `name`, grouped by the local spelling they give it.
    pub(super) fn of(
        &mut self,
        state: &mut State<'_, '_>,
        name: &str,
        language: Language,
    ) -> Result<BTreeMap<String, Vec<ImportAliasRow>>, StoreError> {
        let renames = matches!(
            language,
            Language::Rust | Language::TypeScript | Language::JavaScript | Language::Python
        );
        if !renames {
            return Ok(BTreeMap::new());
        }
        if let Entry::Vacant(entry) = self.languages.entry(language) {
            entry.insert(load(state, language)?);
        }
        let mut locals: BTreeMap<String, Vec<ImportAliasRow>> = BTreeMap::new();
        let rows = self.languages.get(&language).and_then(|map| map.get(name));
        for row in rows.into_iter().flatten() {
            locals
                .entry(row.local.clone())
                .or_default()
                .push(row.clone());
        }
        Ok(locals)
    }
}

fn load(
    state: &mut State<'_, '_>,
    language: Language,
) -> Result<BTreeMap<String, Vec<ImportAliasRow>>, StoreError> {
    let mut map: BTreeMap<String, Vec<ImportAliasRow>> = BTreeMap::new();
    let found = state.snapshot.import_aliases(language, ALIAS_CAP + 1);
    let Some(rows) = state.guard(found)? else {
        return Ok(map);
    };
    if rows.len() > ALIAS_CAP {
        state.reasons.insert("candidate_cap");
    }
    let bytes = rows
        .iter()
        .map(|row| {
            size_of::<ImportAliasRow>()
                + row.path.as_str().len()
                + row.local.len()
                + row.imported.len()
                + row.module.len()
        })
        .sum();
    if !state.charge_lookup(bytes) {
        return Ok(map);
    }
    for row in rows.into_iter().take(ALIAS_CAP) {
        map.entry(row.imported.clone()).or_default().push(row);
    }
    Ok(map)
}

/// Whether the call is bound to one of these imports.
pub(super) fn calls_through(row: &CallReference, aliases: &[ImportAliasRow]) -> bool {
    row.reference.import_ordinal.is_some_and(|ordinal| {
        aliases.iter().any(|alias| {
            alias.ordinal == ordinal && alias.path == row.path && alias.local == row.reference.name
        })
    })
}
