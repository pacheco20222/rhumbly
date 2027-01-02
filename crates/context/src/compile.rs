use crate::{
    Channel, ChannelStats, ContextCoverage, ContextError, ContextReport, ContextRequest,
    ContextTruncation, MAX_BUDGET_BYTES, MAX_LIMIT, Run, channels, fusion,
    pack::{self, Packed},
    terms::{Terms, extract_terms},
    units,
};
use rhumbly_core::Freshness;
use rhumbly_search::Skipped;
use std::{collections::BTreeMap, path::Path};

/// Compiles the smallest verifiable context for a task from the published generation.
///
/// Stages, each bounded and reported: intent terms, candidate channels (symbol, relationship
/// expansion, path, lexical, words), unit resolution against hash-verified bytes, reciprocal rank
/// fusion, overlap merging and byte-budget packing. All reads are checked against the
/// generation pinned at the start. Never writes to the index or the workspace.
pub fn compile(start: &Path, request: &ContextRequest) -> Result<ContextReport, ContextError> {
    validate(request)?;
    let extracted = extract_terms(&request.task);
    if extracted.terms.is_empty() {
        return Err(ContextError::NoTerms);
    }
    let mut run = Run::open(start, request)?;
    let terms = &extracted.terms;
    let mut found = channels::symbols(&mut run, terms)?;
    let mut seeds = channels::relationships(&mut run, &found.seeds, &found.generic)?;
    seeds.append(&mut found.seeds);
    seeds.extend(channels::paths(&mut run, terms, &found.generic)?);
    seeds.extend(channels::lexical(
        &mut run,
        terms,
        &found.found,
        &found.generic,
    )?);
    let mentions_test = fusion::task_mentions_test(&request.task);
    seeds.extend(channels::words(&mut run, terms, mentions_test)?);
    let resolved = units::resolve(&mut run, seeds)?;
    let packed = pack::pack(&mut run, fusion::rank(resolved, &request.task));
    finish(run, extracted, packed)
}

fn validate(request: &ContextRequest) -> Result<(), ContextError> {
    if request.task.trim().is_empty() {
        return Err(ContextError::EmptyTask);
    }
    if request.task.len() > crate::MAX_TASK_BYTES {
        return Err(ContextError::TaskTooLong);
    }
    if !(1..=MAX_LIMIT).contains(&request.limit) {
        return Err(ContextError::LimitOutOfRange);
    }
    if !(1..=MAX_BUDGET_BYTES).contains(&request.budget_bytes) {
        return Err(ContextError::BudgetOutOfRange);
    }
    Ok(())
}

fn partial_reasons(run: &Run<'_>, skipped: &Skipped) -> Vec<&'static str> {
    let notes = &run.notes;
    [
        (skipped.stale_files > 0, "stale_files"),
        (notes.generation_changed, "generation_changed"),
        (notes.timed_out, "query_timeout"),
        (notes.missing_extractions > 0, "missing_extractions"),
        (notes.partial_extractions > 0, "partial_extractions"),
        (skipped.invalid_index_entries > 0, "invalid_index_entries"),
    ]
    .into_iter()
    .filter_map(|(present, label)| present.then_some(label))
    .collect()
}

/// Reasons output is cut or incomplete, in fixed precedence order.
fn truncation(
    run: &Run<'_>,
    terms_capped: bool,
    packed: &Packed,
    channels: &BTreeMap<Channel, ChannelStats>,
) -> ContextTruncation {
    let channel_cap = channels.values().any(|stats| stats.capped);
    let reasons: Vec<&'static str> = [
        (packed.limit_hit, "limit"),
        (packed.budget_hit, "budget"),
        (run.notes.timed_out, "query_timeout"),
        (terms_capped, "term_cap"),
        (channel_cap, "channel_cap"),
    ]
    .into_iter()
    .filter_map(|(present, label)| present.then_some(label))
    .collect();
    ContextTruncation {
        reason: reasons.first().copied(),
        reasons,
        omitted_units: packed.omitted_units,
        omitted_by_reason: packed.omitted_by_reason.clone(),
        omitted_is_lower_bound: run.notes.timed_out || terms_capped || channel_cap,
    }
}

fn finish(run: Run<'_>, extracted: Terms, packed: Packed) -> Result<ContextReport, ContextError> {
    let skipped = run.skipped();
    if run.request.strict && skipped.stale_files > 0 {
        return Err(ContextError::Stale(skipped.stale_files));
    }
    let partial_reasons = partial_reasons(&run, &skipped);
    let channels: BTreeMap<_, _> = Channel::ALL
        .into_iter()
        .map(|channel| {
            (
                channel,
                run.stats.get(&channel).copied().unwrap_or_default(),
            )
        })
        .collect();
    let notes = &run.notes;
    Ok(ContextReport {
        generation: run.generation,
        revision: run.revision.clone(),
        worktree_notice: run.worktree.notice(),
        freshness: run.worktree.freshness(if skipped.stale_files > 0 {
            Freshness::Stale
        } else if partial_reasons.is_empty() {
            Freshness::Fresh
        } else {
            Freshness::Partial
        }),
        partial_reasons,
        text_bytes: run.request.task.len(),
        truncation: truncation(&run, extracted.capped, &packed, &channels),
        terms: extracted.terms,
        terms_capped: extracted.capped,
        items: packed.items,
        omissions: packed.omissions,
        budget_used: packed.used,
        channels,
        coverage: ContextCoverage {
            examined_files: notes.examined_files,
            unexamined_files: notes.unexamined_files,
            missing_extractions: notes.missing_extractions,
            partial_extractions: notes.partial_extractions,
        },
        skipped,
        index_dir: run.index_dir.clone(),
    })
}
