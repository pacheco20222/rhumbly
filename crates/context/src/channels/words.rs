//! Definitions that cover the most plain words of the task, through `rhumbly-search`.

use crate::{
    Anchor, Channel, ContextError, Run, Seed, Term, TermKind, channels::term_evidence,
    fusion::is_test_path, sub_words,
};
use rhumbly_search::words::{WordHit, WordRequest, find_definitions_by_words};

/// Definitions asked for, before test files are put behind the others.
const WORD_LIMIT: usize = 200;
/// Definitions kept.
const WORD_SEEDS: usize = 20;
/// List weight of the best match. Coverage of several words outweighs one literal match.
const BEST_WEIGHT: f64 = 4.0;

/// Seeds for the definitions that cover the task's words. Fewer than two words say too little.
pub(crate) fn words(
    run: &mut Run<'_>,
    terms: &[Term],
    mentions_test: bool,
) -> Result<Vec<Seed>, ContextError> {
    let words = plain_words(terms);
    if words.len() < 2 {
        return Ok(Vec::new());
    }
    let Some(timeout) = run.remaining() else {
        run.record(Channel::Words, 0, true);
        return Ok(Vec::new());
    };
    let request = WordRequest {
        words,
        language: run.request.language,
        limit: WORD_LIMIT,
        timeout,
    };
    let report = find_definitions_by_words(run.start, &request)?;
    if !run.accept(report.generation)? {
        return Ok(Vec::new());
    }
    run.absorb(&report.skipped);
    run.notes.timed_out |= report.timed_out;
    let seeds = seeds(report.hits, mentions_test);
    run.record(Channel::Words, seeds.len(), report.capped);
    Ok(seeds)
}

/// Lowercase words of the identifier terms, compound identifiers split into theirs.
fn plain_words(terms: &[Term]) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for term in terms
        .iter()
        .filter(|term| term.kind == TermKind::Identifier)
    {
        let mut split = sub_words(&term.text);
        if split.is_empty() {
            split.push(term.text.to_ascii_lowercase());
        }
        for word in split {
            if !words.contains(&word) {
                words.push(word);
            }
        }
    }
    words
}

/// Unless the task mentions tests, their long descriptive names do not crowd out the code:
/// every other definition comes first.
fn seeds(mut hits: Vec<WordHit>, mentions_test: bool) -> Vec<Seed> {
    let test = |hit: &WordHit| !mentions_test && is_test_path(hit.definition.path.as_str());
    hits.sort_by(|a, b| test(a).cmp(&test(b)).then(b.score.total_cmp(&a.score)));
    let best = hits.first().map_or(1.0, |hit| hit.score).max(f64::EPSILON);
    hits.into_iter()
        .take(WORD_SEEDS)
        .enumerate()
        .map(|(index, hit)| {
            let definition = hit.definition;
            let mut evidence = term_evidence(Channel::Words, "", index + 1, false);
            evidence.term = None;
            evidence.weight = (BEST_WEIGHT * (hit.score / best).min(1.0) * 1e6).round() / 1e6;
            Seed {
                path: definition.path.clone(),
                hash: definition.provenance.file_hash,
                extractor: definition.provenance.extractor.clone(),
                anchor: Anchor::Definition(Box::new(definition)),
                evidence,
            }
        })
        .collect()
}
