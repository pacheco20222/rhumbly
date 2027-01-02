use crate::{
    Anchor, Channel, ContextError, Run, Seed, Term, TermKind,
    channels::{NATURAL_LANGUAGE_WEIGHT, language_allows, lowercase_word, term_evidence},
    terms::sub_words,
};
use rhumbly_search::{
    BudgetFormat, HitKind, LEXICAL_EXTRACTOR, MAX_BUDGET_BYTES, PATH_EXTRACTOR, SearchMode,
    SearchReport, SearchRequest, TruncationReason, search_in_context,
};
use std::collections::BTreeSet;

/// Most path hits per term.
const PATH_LIMIT: usize = 10;
/// Most content hits per search.
const LEXICAL_LIMIT: usize = 50;
/// Rank every lexical hit takes. Scan order says nothing about relevance, so no hit of a
/// lexical list outranks another.
const LEXICAL_FLAT_RANK: usize = 10;
/// Most content searches per compilation, sub-word searches included. Each scans every file.
const LEXICAL_SEARCH_CAP: usize = 12;

/// Path substring candidates for path-like and identifier terms.
pub(crate) fn paths(
    run: &mut Run<'_>,
    terms: &[Term],
    generic: &BTreeSet<String>,
) -> Result<Vec<Seed>, ContextError> {
    let mut seeds = Vec::new();
    for term in terms
        .iter()
        .filter(|term| matches!(term.kind, TermKind::Path | TermKind::Identifier))
    {
        let Some(report) = run_search(run, &term.text, SearchMode::Path, true, PATH_LIMIT)? else {
            run.record(Channel::Path, 0, true);
            continue;
        };
        let found = path_seeds(run, &report, &term.text, generic.contains(&term.text));
        run.record(
            Channel::Path,
            found.len(),
            report.truncation.reason.is_some(),
        );
        seeds.extend(found);
    }
    Ok(seeds)
}

fn path_seeds(run: &Run<'_>, report: &SearchReport, term: &str, generic: bool) -> Vec<Seed> {
    let hits = report
        .hits
        .iter()
        .filter(|hit| language_allows(run, &hit.path))
        .filter_map(|hit| Some((hit, hit.provenance.file_hash?)));
    hits.enumerate()
        .map(|(index, (hit, hash))| Seed {
            path: hit.path.clone(),
            hash,
            extractor: PATH_EXTRACTOR.to_owned(),
            anchor: Anchor::File,
            evidence: term_evidence(Channel::Path, term, index + 1, generic),
        })
        .collect()
}

/// One literal content search and how its hits are labeled and weighted.
struct Query<'a> {
    pattern: &'a str,
    ignore_case: bool,
    label: &'a str,
    generic: bool,
    /// The task term this search came from has a definition by that name.
    symbol_hit: bool,
}

/// Literal content candidates. Every primary term is searched first; sub-words of identifiers
/// that found nothing exact use whatever part of the search cap remains.
pub(crate) fn lexical(
    run: &mut Run<'_>,
    terms: &[Term],
    found: &BTreeSet<String>,
    generic: &BTreeSet<String>,
) -> Result<Vec<Seed>, ContextError> {
    let mut seeds = Vec::new();
    let mut searches = 0;
    let mut unmatched = Vec::new();
    for term in terms {
        let pattern = match term.kind {
            TermKind::Identifier | TermKind::Literal => term.text.clone(),
            TermKind::Qualified => last_segment(&term.dotted()),
            TermKind::Path => continue,
        };
        let query = Query {
            pattern: &pattern,
            ignore_case: term.kind == TermKind::Identifier
                && !found.contains(&term.text)
                && lowercase_word(&term.text),
            label: &term.text,
            generic: generic.contains(&term.text),
            symbol_hit: found.contains(&term.text),
        };
        let hits = search_term(run, &mut searches, &query)?;
        if hits.is_empty() && !query.symbol_hit && term.kind == TermKind::Identifier {
            unmatched.push((term, query.generic));
        }
        seeds.extend(hits);
    }
    for (term, is_generic) in unmatched {
        for word in sub_words(&term.text) {
            let query = Query {
                pattern: &word,
                ignore_case: true,
                label: &word,
                generic: is_generic,
                symbol_hit: false,
            };
            seeds.extend(search_term(run, &mut searches, &query)?);
        }
    }
    Ok(seeds)
}

fn last_segment(dotted: &str) -> String {
    dotted.rsplit('.').next().unwrap_or_default().to_owned()
}

/// Natural-language-looking terms (lowercase ASCII letters only) with no definition by that
/// name are weak evidence on their own.
fn natural_language_weight(query: &Query<'_>) -> f64 {
    let natural = !query.symbol_hit && lowercase_word(query.label);
    if natural {
        NATURAL_LANGUAGE_WEIGHT
    } else {
        1.0
    }
}

fn search_term(
    run: &mut Run<'_>,
    searches: &mut usize,
    query: &Query<'_>,
) -> Result<Vec<Seed>, ContextError> {
    if *searches >= LEXICAL_SEARCH_CAP {
        run.record(Channel::Lexical, 0, true);
        return Ok(Vec::new());
    }
    *searches += 1;
    let mode = SearchMode::Literal;
    let Some(report) = run_search(run, query.pattern, mode, query.ignore_case, LEXICAL_LIMIT)?
    else {
        return Ok(Vec::new());
    };
    run.notes.examined_files = run.notes.examined_files.max(report.coverage.examined_files);
    run.notes.unexamined_files = run
        .notes
        .unexamined_files
        .max(report.coverage.unexamined_files);
    let weight = natural_language_weight(query);
    let seeds = content_seeds(run, &report, query.label, query.generic, weight);
    run.record(
        Channel::Lexical,
        seeds.len(),
        report.truncation.reason.is_some(),
    );
    Ok(seeds)
}

fn content_seeds(
    run: &Run<'_>,
    report: &SearchReport,
    label: &str,
    generic: bool,
    weight: f64,
) -> Vec<Seed> {
    let hits = report
        .hits
        .iter()
        .filter(|hit| hit.kind == HitKind::Content && language_allows(run, &hit.path))
        .filter_map(|hit| Some((hit, hit.provenance.file_hash?, hit.byte_range?)));
    hits.map(|(hit, hash, range)| {
        let mut evidence = term_evidence(Channel::Lexical, label, LEXICAL_FLAT_RANK, generic);
        evidence.weight *= weight;
        Seed {
            path: hit.path.clone(),
            hash,
            extractor: LEXICAL_EXTRACTOR.to_owned(),
            anchor: Anchor::Span(range),
            evidence,
        }
    })
    .collect()
}

fn run_search(
    run: &mut Run<'_>,
    pattern: &str,
    mode: SearchMode,
    ignore_case: bool,
    limit: usize,
) -> Result<Option<SearchReport>, ContextError> {
    let Some(timeout) = run.remaining() else {
        return Ok(None);
    };
    let request = SearchRequest {
        pattern: pattern.to_owned(),
        mode,
        language: None,
        path: None,
        ignore_case,
        limit,
        budget_bytes: MAX_BUDGET_BYTES,
        format: BudgetFormat::Json,
        strict: run.request.strict,
        timeout,
    };
    let report = search_in_context(run.start, &request, run.generation, run.request.language)?;
    if !run.accept(report.generation)? {
        return Ok(None);
    }
    run.absorb(&report.skipped);
    run.notes.timed_out |= report.truncation.reason == Some(TruncationReason::QueryTimeout);
    Ok(Some(report))
}
