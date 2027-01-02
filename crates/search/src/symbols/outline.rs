//! One document's definitions from the pinned offline index (FR-03 and FR-11).

use super::{CANDIDATE_CAP, CompactOutlineBudget, SymbolHit, result_cost, source::Grounder};
use crate::{
    BudgetFormat, SearchError, Truncation, budget::Collector, deadline::Deadline, validate_bounds,
};
use rhumbly_core::{Freshness, RelativePath, Revision, language_for_path};
use rhumbly_index::{GenerationId, PublishedState, read_published_graph};
use std::{path::Path, time::Duration};

/// Definitions and metadata for one indexed source file.
pub struct OutlineReport {
    /// Generation pinned for read-only lookup.
    pub generation: GenerationId,
    /// Git revision recorded for that generation.
    pub revision: Option<Revision>,
    /// Freshness and extraction completeness for this file.
    pub freshness: Freshness,
    /// Notice about scoped worktree freshness.
    pub worktree_notice: Option<String>,
    /// Bounded definitions in source order.
    pub results: Vec<SymbolHit>,
    /// Reason and count when results are omitted.
    pub truncation: Truncation,
    /// Conservative bytes charged for the results.
    pub budget_used: usize,
}

/// Lists syntactic definitions in source order without live adapters or index writes.
/// The byte budget is charged for the output format beside it.
pub fn outline(
    start: &Path,
    path: &RelativePath,
    limit: usize,
    (format, budget): (BudgetFormat, usize),
    timeout: Duration,
) -> Result<OutlineReport, SearchError> {
    validate_bounds(limit, budget)?;
    let language = language_for_path(path).ok_or(SearchError::UnsupportedOutlineLanguage)?;
    let deadline = Deadline::after(timeout);
    let state = read_published_graph(start, timeout, |workspace, snapshot| {
        let drift = crate::WorktreeCheck::compare(
            workspace,
            &snapshot.generation,
            &snapshot.files,
            deadline.remaining(),
            |candidate| candidate == path,
        );
        let generation = snapshot.generation.id;
        let revision = snapshot.generation.revision.clone();
        let Some(file) = snapshot
            .files
            .binary_search_by(|file| file.path.cmp(path))
            .ok()
            .map(|index| &snapshot.files[index])
        else {
            return Ok((generation, revision, None, None, drift, false));
        };
        let mut bytes = Vec::new();
        let verified = file
            .content_hash
            .is_some_and(|hash| crate::read_verified(&workspace.root, file, &hash, &mut bytes));
        let extraction = file
            .content_hash
            .map(|hash| {
                Ok::<_, rhumbly_store::StoreError>((
                    snapshot.file_extraction_complete(&hash, language)?,
                    snapshot.file_definitions(path, language, CANDIDATE_CAP + 1)?,
                ))
            })
            .transpose()?;
        Ok((
            generation,
            revision,
            extraction,
            verified.then_some(bytes),
            drift,
            true,
        ))
    })?;
    let (generation, revision, extraction, bytes, drift, indexed) = match state {
        PublishedState::Available { snapshot, .. } => snapshot,
        PublishedState::Unavailable(_) => return Err(SearchError::NoPublishedIndex),
        PublishedState::RootMismatch { index_dir, .. } => {
            return Err(SearchError::RootMismatch(index_dir));
        }
    };
    if !indexed {
        if drift.complete() && drift.freshness(Freshness::Fresh) == Freshness::Fresh {
            return Err(SearchError::OutlinePathMissing);
        }
        let collected = Collector::<SymbolHit>::new(format, limit, budget).finish(0);
        return Ok(OutlineReport {
            generation,
            revision,
            freshness: drift.freshness(Freshness::Fresh),
            worktree_notice: drift.notice(),
            results: collected.hits,
            truncation: collected.truncation,
            budget_used: collected.used,
        });
    }
    let (complete, scan) = extraction.ok_or(SearchError::OutlinePathUnverified)?;
    let invalid = scan.invalid > 0;
    let capped = scan.cap_hit;
    let candidates: Vec<_> = scan
        .definitions
        .into_iter()
        .take(CANDIDATE_CAP)
        .map(|definition| definition.symbol)
        .collect();
    let bytes = bytes.ok_or(SearchError::Stale(1))?;
    let (collected, invalid_rows) = collect(
        &revision,
        &candidates,
        &bytes,
        Collector::new(format, limit, budget),
        deadline,
        capped,
    );
    Ok(OutlineReport {
        generation,
        revision,
        worktree_notice: drift.notice(),
        freshness: drift.freshness(if complete && !invalid && !invalid_rows {
            Freshness::Fresh
        } else {
            Freshness::Partial
        }),
        results: collected.hits,
        truncation: collected.truncation,
        budget_used: collected.used,
    })
}

fn collect(
    revision: &Option<Revision>,
    candidates: &[rhumbly_store::SymbolCandidate],
    bytes: &[u8],
    mut collector: Collector<SymbolHit>,
    deadline: Deadline,
    capped: bool,
) -> (crate::budget::Collected<SymbolHit>, bool) {
    let (hits, invalid) = Grounder::from_verified(candidates, bytes, revision.as_ref());
    let mut compact_budget = CompactOutlineBudget::new();
    for hit in hits.into_iter().flatten() {
        if deadline.expired() {
            collector.time_out();
        }
        // Definitions past a closed limit or budget are still counted.
        let format = collector.format();
        let cost = match format {
            BudgetFormat::Compact => compact_budget.cost(&hit),
            format => result_cost(format, &hit) + container_cost(format, &hit),
        };
        if let Some(admitted) = collector.offer_costed(hit, cost)
            && format == BudgetFormat::Compact
        {
            compact_budget.record(admitted);
        }
    }
    if capped {
        collector.cap_candidates();
    }
    (collector.finish(0), invalid > 0)
}

/// JSON repeats the container beside the qualified name.
fn container_cost(format: BudgetFormat, hit: &SymbolHit) -> usize {
    let container = hit.qualified_name.strip_suffix(&hit.name).unwrap_or("");
    match format {
        BudgetFormat::Compact => 0,
        BudgetFormat::Json | BudgetFormat::Jsonl => 48 + format.text_len(container),
    }
}
