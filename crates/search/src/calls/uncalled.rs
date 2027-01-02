//! A query for a type finds no callers because a type is not called.

use super::{Root, state::State};
use crate::symbols::query::QualifiedQuery;
use rhumbly_core::SymbolKind;
use rhumbly_store::{StoreError, SymbolQuery};

/// A type that no call or constructor expression names. Traits and enums keep the notice that no
/// definition can be called.
const UNCALLABLE: &[SymbolKind] = &[SymbolKind::Interface];

/// Records the kind when the name that found no caller is a type.
pub(super) fn find(
    state: &mut State<'_, '_>,
    name: &QualifiedQuery,
    roots: &[Root],
) -> Result<(), StoreError> {
    let constructible = |kind| {
        matches!(
            kind,
            SymbolKind::Class | SymbolKind::Struct | SymbolKind::Record
        )
    };
    if let Some((_, first)) = roots.first() {
        if roots.iter().all(|(_, hit)| constructible(hit.kind)) {
            state.uncalled_type = Some(first.kind);
        }
        return Ok(());
    }
    let query = SymbolQuery {
        name: name.name(),
        ignore_case: state.request.ignore_case,
        kinds: UNCALLABLE,
    };
    let cap = state.limits().count_cap;
    let found = state
        .snapshot
        .definitions(&query, state.request.language, cap);
    let Some(scan) = state.guard(found)? else {
        return Ok(());
    };
    let ignore_case = state.request.ignore_case;
    state.uncalled_type = scan
        .definitions
        .iter()
        .find(|definition| name.matches(&definition.symbol, ignore_case))
        .map(|definition| definition.symbol.kind);
    if state.uncalled_type.is_some() {
        state.unknown_names.clear();
    }
    Ok(())
}
