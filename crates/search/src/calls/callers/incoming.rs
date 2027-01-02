//! The calls that reach one definition, and the ones of its name that do not.

use super::{IncomingMatch, Traversal};
use crate::calls::{
    Root, aliases::calls_through, folds_case, narrowing, semantic::callers::collect_scip_incoming,
    state::State,
};
use rhumbly_core::Language;
use rhumbly_store::{CallReference, ReferenceScan, StoreError};
use std::rc::Rc;

impl Traversal {
    /// Visits the calls that may reach `target`. With `count_missed`, calls of its name that it
    /// does not get are recorded.
    pub(super) fn incoming(
        &mut self,
        state: &mut State<'_, '_>,
        target: &Root,
        count_missed: bool,
        mut visit: impl FnMut(
            &mut Self,
            &mut State<'_, '_>,
            IncomingMatch<'_>,
        ) -> Result<bool, StoreError>,
    ) -> Result<(), StoreError> {
        let language = target.1.language;
        let name = target.0.symbol.name.as_str();
        let Some(scan) = self.scan(state, name, language)? else {
            return Ok(());
        };
        let (verified, upgraded_ts) =
            collect_scip_incoming(state, &mut self.semantic, target, &scan.sites)?;
        for item in verified {
            state.note_linked_at(&item.site.path, item.site.name_range.start());
            if state.stopped() || !visit(self, state, IncomingMatch::Verified(Box::new(item)))? {
                return Ok(());
            }
        }
        let mut matching = None;
        let mut attempted_lookup = false;
        for row in &scan.sites {
            if upgraded_ts.contains(&(
                row.path.clone(),
                row.reference.range.start(),
                row.reference.range.end(),
            )) {
                continue;
            }
            if state.worktree_scope.is_some_and(|files| {
                files
                    .binary_search_by(|file| file.path.cmp(&row.path))
                    .is_err()
            }) {
                continue;
            }
            let historical = target.0.extraction_id < 0 || row.extraction_id < 0;
            // The resolver compares a written class by its full name instead.
            let resolved = !historical && row.reference.receiver_class.is_some();
            if !resolved && !narrowing::qualifier_admits(&row.reference, &target.0, language) {
                if count_missed {
                    self.miss(state, row, target)?;
                }
                continue;
            }
            if state.stopped() {
                break;
            }
            // A proven rename calls the imported name, whatever else the local one matches.
            if !historical && self.calls_another_name(state, row)? {
                continue;
            }
            let policy = if historical {
                narrowing::name_only(&row.reference, row.enclosing.as_ref())
            } else {
                if !attempted_lookup && narrowing::needs_definitions(&row.reference, language) {
                    attempted_lookup = true;
                    matching = self.targets.rows(state, name, language)?;
                }
                // An arity-only lookup can fall back to name links after hitting the memory cap.
                if matching.is_none() && narrowing::uses_receiver_evidence(&row.reference, language)
                {
                    break;
                }
                narrowing::narrow(
                    state,
                    &mut self.owners,
                    &row.reference,
                    &row.path,
                    language,
                    row.enclosing.as_ref(),
                    matching.as_deref(),
                )?
            };
            if policy.receiver_unknown() {
                state.note_unknown_receiver(row);
            }
            if count_missed {
                if policy.allows(&target.0) {
                    state.note_linked(row);
                } else if !policy.receiver_unknown() {
                    self.miss(state, row, target)?;
                }
            }
            if policy.allows(&target.0)
                && !visit(self, state, IncomingMatch::Syntactic { row, policy })?
            {
                break;
            }
        }
        self.renamed(state, target, &mut visit)?;
        if count_missed {
            self.other_script(state, target)?;
        }
        self.overlay_renamed(state, target, &mut visit)
    }

    /// Renames that impact finds in current files, which the published index may not have.
    fn overlay_renamed(
        &mut self,
        state: &mut State<'_, '_>,
        target: &Root,
        visit: &mut impl FnMut(
            &mut Self,
            &mut State<'_, '_>,
            IncomingMatch<'_>,
        ) -> Result<bool, StoreError>,
    ) -> Result<(), StoreError> {
        let language = target.1.language;
        let name = target.0.symbol.name.as_str();
        let Some(overlay) = state
            .overlay
            .filter(|_| language == Language::Rust && target.0.symbol.container.is_none())
        else {
            return Ok(());
        };
        for alias in overlay.aliases(&target.0.symbol.path, name) {
            let Some(scan) = self.scan(state, &alias.spelling, language)? else {
                break;
            };
            for row in scan.sites.iter().filter(|row| alias.matches(row)) {
                let policy = narrowing::name_only(&row.reference, row.enclosing.as_ref());
                if state.stopped() || !visit(self, state, IncomingMatch::Syntactic { row, policy })?
                {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Calls through an import rename of the target's name, linked on the import's evidence.
    fn renamed(
        &mut self,
        state: &mut State<'_, '_>,
        target: &Root,
        visit: &mut impl FnMut(
            &mut Self,
            &mut State<'_, '_>,
            IncomingMatch<'_>,
        ) -> Result<bool, StoreError>,
    ) -> Result<(), StoreError> {
        let language = target.1.language;
        let name = target.0.symbol.name.as_str();
        if target.0.extraction_id < 0 {
            return Ok(());
        }
        let locals = self.aliases.of(state, name, language)?;
        if locals.is_empty() {
            return Ok(());
        }
        let Some(definitions) = self.targets.rows(state, name, language)? else {
            return Ok(());
        };
        for (local, imports) in locals {
            let Some(scan) = self.scan(state, &local, language)? else {
                break;
            };
            for row in scan.sites.iter().filter(|row| calls_through(row, &imports)) {
                if state.stopped() {
                    return Ok(());
                }
                let site = narrowing::Site::from(row);
                let policy =
                    narrowing::through_alias(state, &mut self.owners, &site, name, &definitions)?;
                let Some(policy) = policy.filter(|policy| policy.allows(&target.0)) else {
                    continue;
                };
                if !visit(self, state, IncomingMatch::Syntactic { row, policy })? {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn calls_another_name(
        &mut self,
        state: &mut State<'_, '_>,
        row: &CallReference,
    ) -> Result<bool, StoreError> {
        let site = narrowing::Site::from(row);
        let renamed = narrowing::renamed(state, &mut self.owners, &mut self.targets, &site)?;
        Ok(renamed.is_some())
    }

    /// Records a call that the target does not get, unless evidence ties it to another one.
    fn miss(
        &mut self,
        state: &mut State<'_, '_>,
        row: &CallReference,
        target: &Root,
    ) -> Result<(), StoreError> {
        let language = target.1.language;
        // Impact reads current files over the index and does not report this count.
        if state.overlay.is_some() || state.seen_missed(row) || state.stopped() {
            return Ok(());
        }
        if narrowing::names_other_type(state, &mut self.owners, row, &target.0)? {
            return Ok(());
        }
        let Some(scan) = self.targets.rows(state, &row.reference.name, language)? else {
            return Ok(());
        };
        if narrowing::proven_elsewhere(state, &mut self.owners, row, language, &scan)? {
            state.note_elsewhere(row);
        } else {
            state.note_missed(row);
        }
        Ok(())
    }

    /// JavaScript and TypeScript are linked separately, so a call from the other one is missed.
    fn other_script(&mut self, state: &mut State<'_, '_>, target: &Root) -> Result<(), StoreError> {
        let other = match target.1.language {
            Language::TypeScript => Language::JavaScript,
            Language::JavaScript => Language::TypeScript,
            _ => return Ok(()),
        };
        let name = target.0.symbol.name.as_str();
        let own = self.targets.rows(state, name, other)?;
        if own.is_none_or(|scan| !scan.definitions.is_empty()) {
            return Ok(());
        }
        if let Some(scan) = self.scan(state, name, other)? {
            for row in &scan.sites {
                state.note_missed(row);
            }
        }
        Ok(())
    }

    /// Reads the calls named `name` once per traversal, counting every examined row.
    fn scan(
        &mut self,
        state: &mut State<'_, '_>,
        name: &str,
        language: Language,
    ) -> Result<Option<Rc<ReferenceScan>>, StoreError> {
        let key = (name.to_owned(), language);
        if let Some(scan) = self.scans.get(&key) {
            return Ok(Some(Rc::clone(scan)));
        }
        let limits = state.limits();
        let remaining = limits.scan_cap.saturating_sub(self.scanned);
        if remaining == 0 {
            state.reasons.insert("scan_cap");
            return Ok(None);
        }
        let fetch = remaining.min(limits.candidate_cap + 1);
        let found = state
            .snapshot
            .references(name, folds_case(language), Some(language), fetch);
        let Some(mut scan) = state.guard(found)? else {
            return Ok(None);
        };
        if let Some(overlay) = state.overlay {
            overlay.merge(&mut scan, language, name, folds_case(language), fetch);
        }
        self.scanned += scan.examined;
        let cap_reason = if fetch > limits.candidate_cap {
            "candidate_cap"
        } else {
            "scan_cap"
        };
        state.note_lookup(scan.cap_hit, cap_reason, scan.omitted_paths, scan.invalid);
        scan.sites.truncate(limits.candidate_cap);
        let scan = Rc::new(scan);
        self.scans.insert(key, Rc::clone(&scan));
        Ok(Some(scan))
    }
}
