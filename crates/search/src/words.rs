//! Definitions ranked by the plain words of a task (FR-07).
//!
//! A definition is a candidate when its name or container spells a task word. Candidates are
//! ranked by the distinct words they cover: in the name, the container, the path, and then in
//! their own bytes and the comment above them. Rarer words count more. This says which code
//! talks about the same things as the task; it is no evidence of a relationship.

mod score;

use crate::{SearchError, Skipped, calls::Grounder, deadline::Deadline, symbols::SymbolHit};
use rhumbly_core::Language;
use rhumbly_index::{GenerationId, PublishedState, read_published_calls};
use rhumbly_store::{CallDefinition, CallSnapshot, StoreError};
use score::Vocabulary;
use std::{path::Path, time::Duration};

/// Most words searched.
pub const MAX_WORDS: usize = 16;
/// Most definition rows read by name.
const ROW_CAP: usize = 20_000;
/// Best name matches whose bytes are read.
const SHORTLIST: usize = 400;

/// Words to find definitions by.
pub struct WordRequest {
    /// Lowercase words in task order; only the first [`MAX_WORDS`] are used.
    pub words: Vec<String>,
    /// Optional language restriction.
    pub language: Option<Language>,
    /// Most definitions returned.
    pub limit: usize,
    /// Wall-clock limit.
    pub timeout: Duration,
}

/// One definition and how much of the task it covers.
pub struct WordHit {
    /// The grounded definition.
    pub definition: SymbolHit,
    /// Weighted word coverage, only comparable within one report.
    pub score: f64,
}

/// Definitions in score order, from one pinned generation.
pub struct WordReport {
    /// Pinned generation.
    pub generation: GenerationId,
    /// Best matches, at most the requested limit.
    pub hits: Vec<WordHit>,
    /// The row cap was reached, so some definitions were not considered.
    pub capped: bool,
    /// The deadline passed before every shortlisted definition was read.
    pub timed_out: bool,
    /// Files that could not be verified, and rejected index rows.
    pub skipped: Skipped,
}

/// Finds the definitions that cover the most task words. A definition must cover two distinct
/// words, one of them in its name or container.
pub fn find_definitions_by_words(
    start: &Path,
    request: &WordRequest,
) -> Result<WordReport, SearchError> {
    let deadline = Deadline::after(request.timeout);
    let vocabulary = Vocabulary::new(&request.words);
    let state = read_published_calls(start, request.timeout, |workspace, snapshot| {
        let revision = snapshot.generation.revision.as_ref();
        let grounder = Grounder::new(&workspace.root, &snapshot.files, revision);
        search(snapshot, grounder, &vocabulary, request, deadline)
    })?;
    match state {
        PublishedState::Available { snapshot, .. } => Ok(snapshot),
        PublishedState::Unavailable(_) => Err(SearchError::NoPublishedIndex),
        PublishedState::RootMismatch { index_dir, .. } => Err(SearchError::RootMismatch(index_dir)),
    }
}

fn search(
    snapshot: &CallSnapshot<'_>,
    mut grounder: Grounder<'_>,
    vocabulary: &Vocabulary,
    request: &WordRequest,
    deadline: Deadline,
) -> Result<WordReport, StoreError> {
    let scan = snapshot.definitions_containing(vocabulary.stems(), request.language, ROW_CAP)?;
    let mut shortlist = vocabulary.shortlist(&scan.definitions);
    shortlist.truncate(SHORTLIST);
    let mut hits = Vec::new();
    let mut timed_out = false;
    for candidate in shortlist {
        if deadline.expired() {
            timed_out = true;
            break;
        }
        hits.extend(ground(&mut grounder, vocabulary, &candidate));
    }
    hits.sort_by(|a, b| {
        let key = |hit: &WordHit| {
            (
                hit.definition.path.clone(),
                hit.definition.byte_range.start(),
            )
        };
        b.score
            .total_cmp(&a.score)
            .then_with(|| key(a).cmp(&key(b)))
    });
    hits.truncate(request.limit);
    let mut skipped = grounder.files.skipped.clone();
    skipped.invalid_index_entries += scan.invalid;
    Ok(WordReport {
        generation: snapshot.generation.id,
        hits,
        capped: scan.cap_hit,
        timed_out,
        skipped,
    })
}

fn ground(
    grounder: &mut Grounder<'_>,
    vocabulary: &Vocabulary,
    candidate: &score::Candidate<'_>,
) -> Option<WordHit> {
    let definition: &CallDefinition = candidate.definition;
    let hit = grounder.definition(definition)?;
    let bytes = grounder.files.bytes(&hit.path, &hit.provenance.file_hash)?;
    let score = vocabulary.coverage(candidate, bytes)?;
    Some(WordHit {
        definition: hit,
        score,
    })
}
