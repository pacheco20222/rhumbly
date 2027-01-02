use super::{
    BaseDeclarations, CallLimits, CallReport, CallRequest, CallResults, CallSite, DefinitionCount,
    Enclosing, PathEndpoint, Root, TextReference,
    pack::Pack,
    source::{Grounder, Location},
    unlinked::Unlinked,
};
use crate::{
    SearchError,
    deadline::Deadline,
    symbols::{SymbolHit, missing_in_scope, partial_in_scope},
};
use rhumbly_core::{Freshness, SymbolKind};
use rhumbly_store::{CallReference, CallSnapshot, StoreError};
use rhumbly_workspace::WalkedFile;
use std::{collections::BTreeSet, path::PathBuf};

pub(super) const LOOKUP_BYTES: usize = 32 * 1024 * 1024;

/// Bounded accumulation of one call query over a pinned snapshot.
pub(super) struct State<'a, 'db> {
    pub(super) request: &'a CallRequest,
    pub(super) snapshot: &'a CallSnapshot<'db>,
    pub(super) ground: Grounder<'a>,
    pub(super) pack: Pack,
    pub(super) reasons: BTreeSet<&'static str>,
    /// Newly found callers at the last depth were not expanded. Informational, not truncation.
    pub(super) frontier_unexpanded: bool,
    pub(super) deadline: Deadline,
    pub(super) timed_out: bool,
    pub(super) unknown_names: Vec<String>,
    pub(super) endpoints: Vec<PathEndpoint>,
    pub(super) text_matches: Vec<TextReference>,
    pub(super) base_declarations: BaseDeclarations,
    pub(super) unlinked: Unlinked,
    /// The queried name is a type that no call reaches.
    pub(super) uncalled_type: Option<SymbolKind>,
    pub(super) omitted_paths: usize,
    lookup_bytes: usize,
    pub(super) worktree: Option<crate::WorktreeCheck>,
    pub(super) overlay: Option<&'a crate::impact::overlay::Overlay>,
    pub(super) worktree_scope: Option<&'a [WalkedFile]>,
}

impl<'a, 'db> State<'a, 'db> {
    pub(super) fn new(
        request: &'a CallRequest,
        snapshot: &'a CallSnapshot<'db>,
        ground: Grounder<'a>,
        deadline: Deadline,
    ) -> Self {
        Self {
            request,
            snapshot,
            ground,
            pack: Pack::new(request.limit, request.budget_bytes),
            reasons: BTreeSet::new(),
            frontier_unexpanded: false,
            deadline,
            timed_out: false,
            unknown_names: Vec::new(),
            endpoints: Vec::new(),
            text_matches: Vec::new(),
            base_declarations: BaseDeclarations::default(),
            unlinked: Unlinked::default(),
            uncalled_type: None,
            omitted_paths: 0,
            lookup_bytes: 0,
            worktree: None,
            overlay: None,
            worktree_scope: None,
        }
    }
}

impl State<'_, '_> {
    pub(super) fn limits(&self) -> CallLimits {
        self.request.limits
    }

    pub(super) fn charge_lookup(&mut self, bytes: usize) -> bool {
        self.lookup_bytes = self.lookup_bytes.saturating_add(bytes);
        if self.lookup_bytes > LOOKUP_BYTES {
            self.reasons.insert("lookup_memory_cap");
            return false;
        }
        true
    }

    /// Whether the wall-clock deadline passed, now or at an earlier statement.
    pub(super) fn stopped(&mut self) -> bool {
        if self.deadline.expired() {
            self.timed_out = true;
        }
        self.timed_out
    }

    /// Whether the query should look at no more rows: the deadline passed, or the output is
    /// full and enough of the dropped results were counted.
    pub(super) fn full(&mut self) -> bool {
        self.stopped() || self.pack.counted(self.limits().omitted_cap)
    }

    /// Converts a statement interrupted at the deadline into an empty, timed-out outcome.
    pub(super) fn guard<T>(
        &mut self,
        result: Result<T, StoreError>,
    ) -> Result<Option<T>, StoreError> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(StoreError::Interrupted) => {
                self.timed_out = true;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Records the caps a lookup reached and the stored rows it skipped.
    pub(super) fn note_lookup(
        &mut self,
        cap_hit: bool,
        cap_reason: &'static str,
        omitted_paths: usize,
        invalid: usize,
    ) {
        if cap_hit {
            self.reasons.insert(cap_reason);
        }
        if omitted_paths > 0 {
            self.reasons.insert("path_cap");
            self.omitted_paths += omitted_paths;
        }
        self.ground.files.skipped.invalid_index_entries += invalid;
    }

    pub(super) fn qualifier_matches(&self, row: &CallReference, wanted: &str) -> bool {
        row.reference.qualifier.as_deref().is_some_and(|stored| {
            stored == wanted || self.request.ignore_case && stored.eq_ignore_ascii_case(wanted)
        })
    }

    /// Grounds a call and its enclosing definition against the verified file.
    pub(super) fn reference(
        &mut self,
        row: &CallReference,
    ) -> Option<(CallSite, Option<SymbolHit>)> {
        let caller = match &row.enclosing {
            Some(definition) => {
                let hit = self.ground.definition(definition)?;
                if hit.byte_range.start() > row.reference.range.start()
                    || hit.byte_range.end() < row.reference.range.end()
                {
                    self.ground.files.skipped.invalid_index_entries += 1;
                    return None;
                }
                Some(hit)
            }
            None => None,
        };
        let site = self.ground.site(
            Location {
                path: &row.path,
                hash: row.file_hash,
                extractor: &row.extractor,
                language: row.language,
            },
            &row.reference,
            caller.as_ref().map(Enclosing::from),
        )?;
        Some((site, caller))
    }

    /// Whether any in-scope file or entry weakens the snapshot: missing or partial
    /// extractions, changed files and invalid index rows.
    fn is_partial(&self, missing: usize) -> bool {
        let skipped = &self.ground.files.skipped;
        self.worktree
            .as_ref()
            .is_some_and(|check| check.freshness(Freshness::Fresh) != Freshness::Fresh)
            || missing > 0
            || partial_in_scope(&self.snapshot.coverage, self.request.language) > 0
            || skipped.stale_files > 0
            || skipped.invalid_index_entries > 0
    }

    pub(super) fn complete(&self, missing: usize) -> bool {
        !self.timed_out && self.reasons.is_empty() && !self.is_partial(missing)
    }

    /// The reason shown as primary: the deadline, then the byte budget or limit, then the rest.
    fn primary_reason(&self) -> Option<&'static str> {
        if self.timed_out {
            return Some("query_timeout");
        }
        self.pack
            .reason
            .map(|reason| reason.as_str())
            .or_else(|| self.reasons.first().copied())
    }

    pub(super) fn finish(
        mut self,
        roots: Vec<Root>,
        results: CallResults,
        missing: usize,
        index_dir: PathBuf,
    ) -> Result<CallReport, SearchError> {
        if self.request.strict && self.ground.files.skipped.stale_files > 0 {
            return Err(SearchError::Stale(self.ground.files.skipped.stale_files));
        }
        let partial = self.is_partial(missing);
        if self.timed_out {
            self.reasons.insert("query_timeout");
        }
        // Any other reason so far is a cap that left rows unexamined.
        let uncounted = self.pack.uncounted || !self.reasons.is_empty();
        if let Some(reason) = self.pack.reason {
            self.reasons.insert(reason.as_str());
        }
        let calls_not_linked = self.calls_not_linked(uncounted);
        let unlinked_calls = self.unlinked_calls(uncounted);
        let nothing_found = roots.is_empty()
            && self.uncalled_type.is_none()
            && !matches!(results, CallResults::Refs(_) | CallResults::Path(_));
        if nothing_found && !partial && self.reasons.is_empty() {
            return Err(SearchError::NoCallDefinition);
        }
        let freshness = if self.ground.files.skipped.stale_files > 0 {
            Freshness::Stale
        } else if partial {
            Freshness::Partial
        } else {
            Freshness::Fresh
        };
        Ok(CallReport {
            generation: self.snapshot.generation.id,
            revision: self.snapshot.generation.revision.clone(),
            freshness: self
                .worktree
                .as_ref()
                .map_or(freshness, |check| check.freshness(freshness)),
            worktree_notice: self
                .worktree
                .as_ref()
                .and_then(crate::WorktreeCheck::notice),
            roots: roots.into_iter().map(|(_, hit)| hit).collect(),
            results,
            coverage: self.snapshot.coverage.clone(),
            missing_extractions: missing,
            partial_extractions: partial_in_scope(&self.snapshot.coverage, self.request.language),
            truncation_reason: self.primary_reason(),
            unknown_names: self.unknown_names,
            endpoints: self.endpoints,
            text_matches: self.text_matches,
            base_declarations: self.base_declarations,
            unlinked_calls,
            calls_not_linked,
            uncalled_type: self.uncalled_type,
            omitted_results: self.pack.omitted + self.pack.cut_targets + self.pack.cut_roots,
            cut_targets: self.pack.cut_targets,
            cut_roots: self.pack.cut_roots,
            total_results: DefinitionCount {
                count: self.pack.total(),
                at_least: uncounted,
            },
            omitted_paths: self.omitted_paths,
            truncation_reasons: self.reasons,
            frontier_unexpanded: self.frontier_unexpanded,
            budget_used: self.pack.used,
            skipped: self.ground.files.skipped,
            index_dir,
        })
    }
}

/// Missing extractions in scope, for strict-mode refusal before any lookup.
pub(super) fn missing(snapshot: &CallSnapshot<'_>, request: &CallRequest) -> usize {
    missing_in_scope(&snapshot.coverage, request.language)
}
