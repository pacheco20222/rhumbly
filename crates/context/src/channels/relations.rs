use crate::{
    Anchor, Channel, ContextError, Run, Seed,
    channels::links::{callee_seeds, caller_seeds},
};
use rhumbly_search::{
    BudgetFormat, MAX_BUDGET_BYTES, SearchError,
    calls::{CallLimits, CallQuery, CallReport, CallRequest, INVOCABLE, find_calls_in_context},
    symbols::SymbolHit,
};
use std::collections::BTreeSet;

/// Top symbol hits expanded one hop.
const EXPANDED_HITS: usize = 5;
/// Links requested per traversal. Links of other definitions sharing the name are filtered out
/// afterwards, so this is larger than [`LINKS_PER_HIT`].
const CALL_QUERY_LIMIT: usize = 50;

/// One-hop candidate callers and callees of the top symbol hits.
///
/// The hits are the definitions of qualified terms first, then non-generic terms, then in
/// lookup order. Links are name matches, so their evidence is `candidate`; the call site is
/// an explicit source fact that the item text shows.
pub(crate) fn relationships(
    run: &mut Run<'_>,
    symbol_seeds: &[Seed],
    generic: &BTreeSet<String>,
) -> Result<Vec<Seed>, ContextError> {
    let mut seeds = Vec::new();
    for (root, generic) in top_roots(symbol_seeds, generic) {
        for channel in [Channel::Callers, Channel::Callees] {
            let Some(report) = traverse(run, root, channel)? else {
                continue;
            };
            let found = if channel == Channel::Callers {
                caller_seeds(&report, root, generic)
            } else {
                callee_seeds(&report, root, generic)
            };
            run.record(
                channel,
                found.seeds.len(),
                report.truncation_reason.is_some(),
            );
            run.record_generic_skips(channel, found.skipped_generic);
            seeds.extend(found.seeds);
        }
    }
    Ok(seeds)
}

/// The callable definitions to expand, with whether their term is generic.
fn top_roots<'a>(
    symbol_seeds: &'a [Seed],
    generic: &BTreeSet<String>,
) -> Vec<(&'a SymbolHit, bool)> {
    let mut ordered: Vec<&Seed> = symbol_seeds.iter().collect();
    ordered.sort_by_key(|seed| {
        (
            !seed.evidence.identity,
            seed.evidence
                .term
                .as_ref()
                .is_some_and(|term| generic.contains(term)),
            seed.evidence.rank,
        )
    });
    let mut roots: Vec<(&SymbolHit, bool)> = Vec::new();
    for seed in ordered {
        let Anchor::Definition(hit) = &seed.anchor else {
            continue;
        };
        let known = roots
            .iter()
            .any(|(root, _)| root.path == hit.path && root.byte_range == hit.byte_range);
        if INVOCABLE.contains(&hit.kind) && !known && roots.len() < EXPANDED_HITS {
            roots.push((hit, seed.evidence.generic));
        }
    }
    roots
}

fn traverse(
    run: &mut Run<'_>,
    root: &SymbolHit,
    channel: Channel,
) -> Result<Option<CallReport>, ContextError> {
    let Some(timeout) = run.remaining() else {
        run.record(channel, 0, true);
        return Ok(None);
    };
    let operation = if channel == Channel::Callers {
        CallQuery::Callers { depth: 1 }
    } else {
        CallQuery::Callees
    };
    let request = CallRequest {
        query: root.qualified_name.clone(),
        operation,
        language: run.request.language,
        ignore_case: false,
        limit: CALL_QUERY_LIMIT,
        budget_bytes: MAX_BUDGET_BYTES,
        format: BudgetFormat::Json,
        all_candidates: true,
        snippet: false,
        strict: run.request.strict,
        timeout,
        limits: CallLimits {
            omitted_cap: 1,
            ..CallLimits::default()
        },
    };
    let report = match find_calls_in_context(run.start, &request, run.generation) {
        Ok(report) => report,
        Err(SearchError::NoCallDefinition) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !run.accept(report.generation)? {
        return Ok(None);
    }
    run.absorb(&report.skipped);
    run.notes.timed_out |= report.truncation_reasons.contains("query_timeout");
    Ok(Some(report))
}
