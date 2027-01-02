use crate::{
    Anchor, Channel, ContextError, Run, Seed, Term, TermKind,
    channels::{NATURAL_LANGUAGE_WEIGHT, is_prose, lowercase_word, term_evidence},
};
use rhumbly_search::{
    BudgetFormat, MAX_BUDGET_BYTES, TruncationReason,
    calls::{CallLimits, CallQuery, CallRequest, CallResults, find_calls_in_context},
    symbols::{SymbolHit, SymbolReport, SymbolRequest, find_symbols_in_context},
};
use std::collections::BTreeSet;

/// Most definitions read per term. A term that fills it is ambiguous, hence generic.
pub(crate) const SYMBOL_LIMIT: usize = 20;
/// Most definitions a plain identifier may have to count as an exact-name match.
const EXACT_NAME_MAX_HITS: usize = 3;
/// Call sites at or above which a name counts as high-degree.
const REFS_GENERIC_THRESHOLD: usize = 200;
/// Most terms probed for call-site degree.
const DEGREE_PROBE_TERMS: usize = 8;

/// Exact-symbol candidates and what they revealed about the terms.
#[derive(Default)]
pub(crate) struct SymbolOutcome {
    pub(crate) seeds: Vec<Seed>,
    /// Terms with at least one definition.
    pub(crate) found: BTreeSet<String>,
    /// Terms whose ambiguity or call-site degree marks them generic.
    pub(crate) generic: BTreeSet<String>,
}

/// Looks up each identifier and qualified term, exact case first.
pub(crate) fn symbols(run: &mut Run<'_>, terms: &[Term]) -> Result<SymbolOutcome, ContextError> {
    let prose = is_prose(terms);
    let mut outcome = SymbolOutcome::default();
    let mut probes = 0;
    for term in terms
        .iter()
        .filter(|term| matches!(term.kind, TermKind::Identifier | TermKind::Qualified))
    {
        let Some(report) = lookup(run, term)? else {
            run.record(Channel::Symbol, 0, true);
            continue;
        };
        if report.results.is_empty() {
            continue;
        }
        let mut generic = report.results.len() >= SYMBOL_LIMIT;
        if !generic && term.kind == TermKind::Identifier && probes < DEGREE_PROBE_TERMS {
            probes += 1;
            generic = high_degree(run, term)?;
        }
        outcome.found.insert(term.text.clone());
        if generic {
            outcome.generic.insert(term.text.clone());
        }
        run.record(
            Channel::Symbol,
            report.results.len(),
            report.results.len() >= SYMBOL_LIMIT,
        );
        outcome
            .seeds
            .extend(seeds_for(term, report.results, generic, prose));
    }
    Ok(outcome)
}

fn seeds_for(term: &Term, hits: Vec<SymbolHit>, generic: bool, prose: bool) -> Vec<Seed> {
    let count = hits.len();
    let ordinary = prose && term.kind == TermKind::Identifier && lowercase_word(&term.text);
    hits.into_iter()
        .enumerate()
        .map(|(index, hit)| {
            let mut evidence = term_evidence(Channel::Symbol, &term.text, index + 1, generic);
            evidence.identity = term.kind == TermKind::Qualified;
            if ordinary {
                evidence.weight *= NATURAL_LANGUAGE_WEIGHT;
            }
            evidence.exact_name = term.kind == TermKind::Identifier
                && !ordinary
                && !generic
                && count <= EXACT_NAME_MAX_HITS
                && hit.name == term.text;
            Seed {
                path: hit.path.clone(),
                hash: hit.provenance.file_hash,
                extractor: hit.provenance.extractor.clone(),
                anchor: Anchor::Definition(Box::new(hit)),
                evidence,
            }
        })
        .collect()
}

fn lookup(run: &mut Run<'_>, term: &Term) -> Result<Option<SymbolReport>, ContextError> {
    let mut report = request(run, term, false)?;
    if report
        .as_ref()
        .is_some_and(|found| found.results.is_empty())
        && term.kind == TermKind::Identifier
    {
        report = request(run, term, true)?;
    }
    let Some(report) = report else {
        return Ok(None);
    };
    if !run.accept(report.generation)? {
        return Ok(None);
    }
    run.absorb(&report.skipped);
    run.notes.missing_extractions = run
        .notes
        .missing_extractions
        .max(report.missing_extractions);
    run.notes.partial_extractions = run
        .notes
        .partial_extractions
        .max(report.partial_extractions);
    run.notes.timed_out |= report.truncation.reason == Some(TruncationReason::QueryTimeout);
    Ok(Some(report))
}

fn request(
    run: &mut Run<'_>,
    term: &Term,
    ignore_case: bool,
) -> Result<Option<SymbolReport>, ContextError> {
    let Some(timeout) = run.remaining() else {
        return Ok(None);
    };
    let request = SymbolRequest {
        query: term.dotted(),
        kinds: Vec::new(),
        language: run.request.language,
        ignore_case,
        limit: SYMBOL_LIMIT,
        budget_bytes: MAX_BUDGET_BYTES,
        format: BudgetFormat::Json,
        strict: run.request.strict,
        timeout,
    };
    Ok(Some(find_symbols_in_context(
        run.start,
        &request,
        run.generation,
    )?))
}

/// Whether the name has at least [`REFS_GENERIC_THRESHOLD`] call sites.
fn high_degree(run: &mut Run<'_>, term: &Term) -> Result<bool, ContextError> {
    let Some(timeout) = run.remaining() else {
        return Ok(false);
    };
    let request = CallRequest {
        query: term.text.clone(),
        operation: CallQuery::Refs { qualifier: None },
        language: run.request.language,
        ignore_case: false,
        limit: REFS_GENERIC_THRESHOLD,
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
    let report = find_calls_in_context(run.start, &request, run.generation)?;
    if !run.accept(report.generation)? {
        return Ok(false);
    }
    run.absorb(&report.skipped);
    Ok(matches!(
        &report.results,
        CallResults::Refs(sites) if sites.len() >= REFS_GENERIC_THRESHOLD
    ))
}
