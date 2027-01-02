//! `refs` of a name also lists the calls made through an import rename of it.

use crate::calls::{
    aliases::{Aliases, calls_through},
    state::State,
};
use rhumbly_core::Language;
use rhumbly_store::{CallReference, StoreError};

const RENAMING: [Language; 4] = [
    Language::JavaScript,
    Language::Python,
    Language::Rust,
    Language::TypeScript,
];

/// Appends at most `cap` minus the sites already found.
pub(super) fn append(
    state: &mut State<'_, '_>,
    name: &str,
    sites: &mut Vec<CallReference>,
    cap: usize,
) -> Result<(), StoreError> {
    let mut aliases = Aliases::default();
    let asked = state.request.language;
    for language in RENAMING {
        if asked.is_some_and(|asked| asked != language) {
            continue;
        }
        for (local, imports) in aliases.of(state, name, language)? {
            let room = cap.saturating_sub(sites.len());
            if room == 0 {
                state.reasons.insert("candidate_cap");
                return Ok(());
            }
            let found = state
                .snapshot
                .references(&local, false, Some(language), cap + 1);
            let Some(scan) = state.guard(found)? else {
                return Ok(());
            };
            state.note_lookup(
                scan.cap_hit,
                "candidate_cap",
                scan.omitted_paths,
                scan.invalid,
            );
            let through = scan.sites.into_iter();
            sites.extend(
                through
                    .filter(|row| calls_through(row, &imports))
                    .take(room),
            );
        }
    }
    Ok(())
}
