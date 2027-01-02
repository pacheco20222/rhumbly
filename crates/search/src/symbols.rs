//! Pinned and source-grounded definition lookup (FR-03 and FR-11).

mod definition_source;
mod outline;
mod outline_budget;
pub(crate) mod query;
mod scope;
pub use definition_source::{DefinitionSource, source_lines};
pub use outline::{OutlineReport, outline};
pub use outline_budget::{CompactOutlineBudget, outline_container};
pub(crate) mod source;

pub(crate) use scope::{missing_in_scope, partial_in_scope};

use crate::{
    BudgetFormat, SearchError, Skipped, Truncation, TruncationReason,
    budget::{Collected, Collector, digits},
    deadline::Deadline,
    validate_bounds,
};
use query::{QualifiedQuery, ranked};
use rhumbly_core::Language;
use rhumbly_core::{
    ByteRange, Certainty, ContentHash, Freshness, RelativePath, Revision, SymbolKind,
};
use rhumbly_index::{GenerationId, PublishedState, current_extractor_ids, read_published_symbols};
pub use rhumbly_store::LanguageCoverage;
use rhumbly_store::{SymbolCandidate, SymbolQuery, SymbolSnapshot};
use source::DefinitionText;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

pub(crate) const CANDIDATE_CAP: usize = 10_000;

/// Options for looking up an exact or qualified symbol name.
pub struct SymbolRequest {
    /// Name with optional dot, double-colon or backslash qualification.
    pub query: String,
    /// Allowed kinds, or all kinds when empty.
    pub kinds: Vec<SymbolKind>,
    /// Optional language restriction.
    pub language: Option<Language>,
    /// Compare names and container segments using ASCII case folding.
    pub ignore_case: bool,
    /// Maximum number of returned definitions.
    pub limit: usize,
    /// Hard byte bound for serialized results.
    pub budget_bytes: usize,
    /// Output format the budget is charged for.
    pub format: BudgetFormat,
    /// Refuse missing extraction coverage or stale files examined during lookup.
    pub strict: bool,
    /// Wall-clock limit. When it passes, the lookup stops and reports `query_timeout`.
    pub timeout: Duration,
}

/// An explicit definition grounded in the bytes of the published file.
#[derive(Clone)]
pub struct SymbolHit {
    /// Repository-relative path.
    pub path: RelativePath,
    /// Definition kind.
    pub kind: SymbolKind,
    /// Unqualified source spelling.
    pub name: String,
    /// Dot-qualified name.
    pub qualified_name: String,
    /// Language of the definition.
    pub language: Language,
    /// One-based line of the name.
    pub line: u64,
    /// One-based byte column of the name.
    pub column: u64,
    /// Whole definition.
    pub byte_range: ByteRange,
    /// Name in the definition.
    pub name_range: ByteRange,
    /// Optional bounded definition text.
    pub snippet: Option<crate::Snippet>,
    /// Optional source of the definition, as many whole lines as the budget admits.
    pub source: Option<DefinitionSource>,
    /// First line of the definition, capped on a character boundary.
    pub signature: String,
    /// Source evidence for the definition.
    pub provenance: SymbolProvenance,
}

/// Evidence associated with a definition.
#[derive(Clone)]
pub struct SymbolProvenance {
    /// Git revision, when the workspace has one.
    pub revision: Option<Revision>,
    /// Digest of the grounded file.
    pub file_hash: ContentHash,
    /// Versioned structural extractor.
    pub extractor: String,
    /// Syntactic definition certainty.
    pub certainty: Certainty,
}

/// Definition results and their pinned generation metadata.
pub struct SymbolReport {
    /// Published generation identifier.
    pub generation: GenerationId,
    /// Git revision of the published snapshot.
    pub revision: Option<Revision>,
    /// Freshness of the checked candidates.
    pub freshness: Freshness,
    /// Notice about scoped worktree freshness.
    pub worktree_notice: Option<String>,
    /// Returned definitions.
    pub results: Vec<SymbolHit>,
    /// Truncation metadata.
    pub truncation: Truncation,
    /// More database candidates existed than could enter the ranked lookup.
    pub candidate_cap_hit: bool,
    /// Ranked candidates left unvisited after the result limit or budget closed.
    pub unexamined_candidates: usize,
    /// Published files in scope without a completed extraction attempt.
    pub missing_extractions: usize,
    /// In-scope files whose current extraction is partial, so some definitions may be absent.
    pub partial_extractions: usize,
    /// Directory to delete and rebuild if derived index entries are invalid.
    pub index_dir: PathBuf,
    /// Per-language extraction coverage of the published snapshot.
    pub coverage: BTreeMap<Language, LanguageCoverage>,
    /// Conservative bytes charged to results.
    pub budget_used: usize,
    /// Estimated bytes every definition needs with its whole source, when source was requested.
    pub whole_source_cost: Option<usize>,
    /// Lower bound used to admit the first result when none fit.
    pub first_result_cost: Option<usize>,
    /// Candidate files excluded because their bytes could not be verified.
    pub skipped: Skipped,
}

/// Looks up published definitions without writing to the index.
pub fn find_symbols(start: &Path, request: &SymbolRequest) -> Result<SymbolReport, SearchError> {
    lookup(start, request, DefinitionText::Omitted, None)
}

/// Looks up published definitions with bounded snippets from the verified file bytes.
pub fn find_symbols_with_snippets(
    start: &Path,
    request: &SymbolRequest,
) -> Result<SymbolReport, SearchError> {
    lookup(start, request, DefinitionText::Snippet, None)
}

/// Looks up published definitions with their source from the verified file bytes.
pub fn find_symbols_with_source(
    start: &Path,
    request: &SymbolRequest,
) -> Result<SymbolReport, SearchError> {
    let source = DefinitionText::Source {
        format: request.format,
        budget: request.budget_bytes,
    };
    lookup(start, request, source, None)
}

/// Looks up a symbol for a context query that already checked its pinned generation.
pub fn find_symbols_in_context(
    start: &Path,
    request: &SymbolRequest,
    generation: GenerationId,
) -> Result<SymbolReport, SearchError> {
    lookup(start, request, DefinitionText::Omitted, Some(generation))
}

fn lookup(
    start: &Path,
    request: &SymbolRequest,
    text: DefinitionText,
    checked: Option<GenerationId>,
) -> Result<SymbolReport, SearchError> {
    let name = QualifiedQuery::parse(&request.query)?;
    validate_bounds(request.limit, request.budget_bytes)?;
    let deadline = Deadline::after(request.timeout);
    let query = SymbolQuery {
        name: name.name(),
        ignore_case: request.ignore_case,
        kinds: &request.kinds,
    };
    let (workspace, snapshot) = match read_published_symbols(
        start,
        &query,
        CANDIDATE_CAP + 1,
        &current_extractor_ids(),
        request.timeout,
    )? {
        PublishedState::Available {
            workspace,
            snapshot,
        } => (workspace, snapshot),
        PublishedState::Unavailable(_) => return Err(SearchError::NoPublishedIndex),
        PublishedState::RootMismatch { index_dir, .. } => {
            return Err(SearchError::RootMismatch(index_dir));
        }
    };
    report(
        &workspace, snapshot, request, &name, deadline, text, checked,
    )
}

fn report(
    workspace: &rhumbly_workspace::Workspace,
    mut snapshot: SymbolSnapshot,
    request: &SymbolRequest,
    name: &QualifiedQuery,
    deadline: Deadline,
    text: DefinitionText,
    checked: Option<GenerationId>,
) -> Result<SymbolReport, SearchError> {
    let (generation, files) = &snapshot.snapshot;
    let drift = crate::WorktreeCheck::unless_checked(
        checked,
        workspace,
        generation,
        files,
        deadline,
        |path| crate::freshness::structural(path, request.language),
    );
    drift.enforce(request.strict)?;
    let missing_extractions = missing_in_scope(&snapshot.coverage, request.language);
    let partial_extractions = partial_in_scope(&snapshot.coverage, request.language);
    if request.strict && missing_extractions > 0 {
        return Err(SearchError::MissingExtractions(missing_extractions));
    }
    let grounded = ground_candidates(
        &workspace.root,
        &mut snapshot,
        request,
        name,
        deadline,
        text,
    );
    if request.strict && grounded.skipped.stale_files > 0 {
        return Err(SearchError::Stale(grounded.skipped.stale_files));
    }
    let (generation, _) = snapshot.snapshot;
    let GroundedCandidates {
        collected,
        skipped,
        candidate_cap_hit,
        unexamined_candidates,
        whole_source_cost,
    } = grounded;
    let partial = missing_extractions > 0
        || partial_extractions > 0
        || skipped.stale_files > 0
        || skipped.invalid_index_entries > 0;
    Ok(SymbolReport {
        generation: generation.id,
        revision: generation.revision,
        freshness: drift.freshness(if skipped.stale_files > 0 {
            Freshness::Stale
        } else if partial {
            Freshness::Partial
        } else {
            Freshness::Fresh
        }),
        worktree_notice: drift.notice(),
        results: collected.hits,
        truncation: collected.truncation,
        candidate_cap_hit,
        unexamined_candidates,
        missing_extractions,
        partial_extractions,
        index_dir: workspace.index_dir(),
        coverage: snapshot.coverage,
        budget_used: collected.used,
        whole_source_cost,
        first_result_cost: collected.first_rejected_cost,
        skipped,
    })
}

struct GroundedCandidates {
    collected: Collected<SymbolHit>,
    skipped: Skipped,
    candidate_cap_hit: bool,
    unexamined_candidates: usize,
    whole_source_cost: Option<usize>,
}

fn ground_candidates(
    root: &Path,
    snapshot: &mut SymbolSnapshot,
    request: &SymbolRequest,
    name: &QualifiedQuery,
    deadline: Deadline,
    text: DefinitionText,
) -> GroundedCandidates {
    let candidate_cap_hit = snapshot.candidates.len() > CANDIDATE_CAP || snapshot.omitted_paths > 0;
    snapshot.candidates.truncate(CANDIDATE_CAP);
    let candidates = ranked(std::mem::take(&mut snapshot.candidates), request, name);
    let (generation, files) = &snapshot.snapshot;
    let mut grounder =
        source::Grounder::new(root, files, &candidates, generation.revision.as_ref());
    grounder.text = text;
    let (mut collected, unexamined_candidates, whole_source_cost) = collect(
        &mut grounder,
        &candidates,
        request,
        candidate_cap_hit,
        deadline,
    );
    if snapshot.timed_out {
        collected.truncation.reason = Some(TruncationReason::QueryTimeout);
        collected.truncation.omitted_is_lower_bound = true;
    } else if candidate_cap_hit && collected.truncation.reason.is_none() {
        collected.truncation.reason = Some(TruncationReason::CandidateCap);
    }
    GroundedCandidates {
        collected,
        skipped: grounder.skipped,
        candidate_cap_hit,
        unexamined_candidates,
        whole_source_cost: matches!(text, DefinitionText::Source { .. })
            .then_some(whole_source_cost),
    }
}

fn collect(
    grounder: &mut source::Grounder<'_>,
    candidates: &[SymbolCandidate],
    request: &SymbolRequest,
    candidate_cap_hit: bool,
    deadline: Deadline,
) -> (Collected<SymbolHit>, usize, usize) {
    let mut collector = Collector::new(request.format, request.limit, request.budget_bytes);
    let mut examined = 0;
    let mut whole_source_cost = 0;
    for (index, candidate) in candidates.iter().enumerate() {
        if deadline.expired() {
            collector.time_out();
        }
        if collector.is_closed()
            || collector.stop_at_limit()
            || collector.stop_at_budget(minimum_cost(request.format, candidate))
        {
            break;
        }
        examined += 1;
        if let Some(mut hit) = grounder.hit(index) {
            whole_source_cost += cut_source(&mut hit, request.format, collector.remaining());
            let cost = result_cost(request.format, &hit);
            let cut = hit.source.as_ref().is_some_and(DefinitionSource::truncated);
            collector.offer_costed(hit, cost);
            if cut {
                collector.exhaust_budget();
            }
        }
    }
    let unexamined = candidates.len() - examined;
    whole_source_cost += candidates[examined..]
        .iter()
        .map(|candidate| {
            minimum_cost(request.format, candidate)
                + definition_source::estimated_cost(request.format, candidate.range)
        })
        .sum::<usize>();
    (
        collector.finish(unexamined + usize::from(candidate_cap_hit)),
        unexamined,
        whole_source_cost,
    )
}

/// Cuts the source of `hit`, if it has one, so that the hit fits `budget`. Returns the bytes the
/// hit needs with its whole source.
fn cut_source(hit: &mut SymbolHit, format: BudgetFormat, budget: usize) -> usize {
    let cost = result_cost(format, hit);
    let Some(source) = &mut hit.source else {
        return cost;
    };
    let other = cost - source.cost(format);
    source.cut_to(format, budget.saturating_sub(other));
    other + source.whole_cost(format)
}

/// Fixed bytes of a pretty-printed definition in the envelope's array: every key, 20-digit
/// coordinates, 64-character digests and the longest labels.
const JSON_RESULT_BYTES: usize = 712;
/// The same definition on a single line, with its separator.
const JSONL_RESULT_BYTES: usize = 540;
/// Keys, flags and indentation around a snippet's text in either JSON format.
const SNIPPET_KEY_BYTES: usize = 96;

/// Least a candidate can cost once grounded, used to stop before reading its file.
fn minimum_cost(format: BudgetFormat, candidate: &SymbolCandidate) -> usize {
    let name = format.text_len(&candidate.name);
    let container = candidate
        .container
        .as_ref()
        .map_or(0, |container| format.text_len(container) + 1);
    let line = format.text_len(candidate.path.as_str()) + container + name;
    match format {
        BudgetFormat::Compact => line,
        BudgetFormat::Json => JSON_RESULT_BYTES + line + name,
        BudgetFormat::Jsonl => JSONL_RESULT_BYTES + line + name,
    }
}

/// Upper bound on the bytes one definition occupies in `format`.
pub fn result_cost(format: BudgetFormat, hit: &SymbolHit) -> usize {
    let snippet = hit.snippet.as_ref().map(|snippet| match format {
        BudgetFormat::Compact => source_lines(&snippet.text)
            .map(|line| "  \n".len() + format.snippet_len(line))
            .sum(),
        BudgetFormat::Json | BudgetFormat::Jsonl => format.snippet_len(&snippet.text),
    });
    let source = hit.source.as_ref().map_or(0, |source| source.cost(format));
    let fixed = match format {
        BudgetFormat::Compact => {
            return definition_line(hit)
                + hit.kind.as_str().len()
                + format.text_len(&hit.signature)
                + ":   \n".len()
                + snippet.map_or(0, |bytes: usize| bytes + "…".len())
                + source;
        }
        BudgetFormat::Json => JSON_RESULT_BYTES,
        BudgetFormat::Jsonl => JSONL_RESULT_BYTES,
    };
    fixed
        + snippet.map_or(0, |bytes| bytes + SNIPPET_KEY_BYTES)
        + source
        + format.text_len(hit.path.as_str())
        + format.text_len(&hit.name)
        + format.text_len(&hit.qualified_name)
        + format.text_len(&hit.signature)
        + format.text_len(&hit.provenance.extractor)
}

/// Compact bytes of `path:line:column name`.
pub(crate) fn definition_line(hit: &SymbolHit) -> usize {
    BudgetFormat::Compact.text_len(hit.path.as_str())
        + digits(hit.line)
        + digits(hit.column)
        + BudgetFormat::Compact.text_len(&hit.qualified_name)
        + ":: ".len()
}
