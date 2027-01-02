//! Grounded, bounded implementation navigation using schema-8 base hints (FR-03).
mod budget;
mod traversal;
pub use budget::{CompactImplementationsBudget, split_directory};

use crate::{
    BudgetFormat, SearchError, Skipped, Truncation, TruncationReason,
    budget::Collector,
    calls::source::Grounder,
    deadline::Deadline,
    symbols::{
        LanguageCoverage, SymbolHit, missing_in_scope, partial_in_scope, query::QualifiedQuery,
    },
    validate_bounds,
};
use rhumbly_core::{Freshness, Language, Revision, SymbolKind};
use rhumbly_index::{GenerationId, PublishedState, read_published_calls};
use rhumbly_store::{CallDefinition, CallSnapshot, StoreError};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};
use traversal::{TargetQuery, Walk};

/// Maximum hierarchy depth.
pub const MAX_DEPTH: usize = 8;
/// Maximum timeout accepted by the implementations command, in milliseconds.
pub const MAX_TIMEOUT_MS: u64 = crate::MAX_TIMEOUT_SECS * 1000;

/// Options shared by CLI, MCP and Rust callers.
pub struct ImplementationRequest {
    /// Exact, qualified name or a source identity of the form `@path:byte_start`.
    pub query: String,
    /// Number of hierarchy edges to follow.
    pub depth: usize,
    /// Maximum number of implementation results.
    pub limit: usize,
    /// Hard byte budget for the serialized results.
    pub budget_bytes: usize,
    /// Output format the budget is charged for.
    pub format: BudgetFormat,
    /// Refuse stale files and missing extraction coverage.
    pub strict: bool,
    /// Time limit for the lookup.
    pub timeout: Duration,
    /// HEAD or the full object ID of the currently published revision.
    pub revision: Option<String>,
}

/// One candidate declaration with the shortest discovered distance from the target.
pub struct Implementation {
    /// Grounded declaration. Its provenance certainty describes the implementation link.
    pub definition: SymbolHit,
    /// Hierarchy distance.
    pub depth: usize,
}

/// Result of identifying the target before following base links.
#[derive(Clone, Copy)]
pub enum Resolution {
    /// Exactly one grounded target.
    Resolved,
    /// More than one grounded target.
    Ambiguous,
    /// No matching target in the searchable snapshot.
    Unresolved,
    /// Lookup could not establish uniqueness or absence.
    Incomplete,
}

impl Resolution {
    /// Wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Resolved => "resolved",
            Self::Ambiguous => "ambiguous",
            Self::Unresolved => "unresolved",
            Self::Incomplete => "incomplete",
        }
    }
}

/// Implementation results and pinned snapshot metadata.
pub struct ImplementationReport {
    pub generation: GenerationId,
    pub revision: Option<Revision>,
    pub freshness: Freshness,
    pub worktree_notice: Option<String>,
    pub resolution: Resolution,
    pub targets: Vec<SymbolHit>,
    pub results: Vec<Implementation>,
    pub truncation: Truncation,
    pub skipped: Skipped,
    pub coverage: BTreeMap<Language, LanguageCoverage>,
    pub index_dir: PathBuf,
    pub budget_used: usize,
}

/// Finds implementation candidates from one pinned, read-only generation.
pub fn find_implementations(
    start: &Path,
    request: &ImplementationRequest,
) -> Result<ImplementationReport, SearchError> {
    validate_bounds(request.limit, request.budget_bytes)?;
    if !(1..=MAX_DEPTH).contains(&request.depth) {
        return Err(SearchError::InvalidImplementationDepth);
    }
    let query = if request.query.starts_with('@') {
        TargetQuery::location(&request.query)?
    } else {
        TargetQuery::Name(QualifiedQuery::parse(&request.query)?)
    };
    let deadline = Deadline::after(request.timeout.min(Duration::from_millis(MAX_TIMEOUT_MS)));
    match read_published_calls(start, deadline.remaining(), |workspace, snapshot| {
        let current = workspace.revision.as_ref();
        let indexed = snapshot.generation.revision.as_ref();
        let revision_changed = current != indexed;
        if let Some(revision) = &request.revision {
            let matches = if revision == "HEAD" {
                current.is_some() && !revision_changed
            } else {
                !revision_changed
                    && revision.parse::<Revision>().ok().as_ref() == indexed
                    && indexed.is_some()
            };
            if !matches {
                return Ok(Err(SearchError::ImplementationRevisionUnavailable));
            }
        }
        if revision_changed && request.strict {
            return Ok(Err(SearchError::ImplementationRevisionUnavailable));
        }
        let language = match &query {
            TargetQuery::Location(path, _) => rhumbly_core::language_for_path(path),
            TargetQuery::Name(_) => None,
        };
        let drift = crate::WorktreeCheck::compare(
            workspace,
            &snapshot.generation,
            &snapshot.files,
            deadline.remaining(),
            |path| crate::freshness::structural(path, language),
        );
        if let Err(error) = drift.enforce(request.strict) {
            return Ok(Err(error));
        }
        let ground = Grounder::new(&workspace.root, &snapshot.files, indexed);
        run(
            snapshot,
            request,
            query,
            ground,
            deadline,
            revision_changed,
            workspace.index_dir(),
        )
        .map(|result| {
            result.map(|mut report| {
                report.freshness = drift.freshness(report.freshness);
                report.worktree_notice = drift.notice();
                if report.freshness == Freshness::Stale
                    && matches!(report.resolution, Resolution::Unresolved)
                {
                    report.resolution = Resolution::Incomplete;
                }
                report
            })
        })
    })? {
        PublishedState::Available { snapshot, .. } => snapshot,
        PublishedState::Unavailable(_) => Err(SearchError::NoPublishedIndex),
        PublishedState::RootMismatch { index_dir, .. } => Err(SearchError::RootMismatch(index_dir)),
    }
}

fn run(
    snapshot: &CallSnapshot<'_>,
    request: &ImplementationRequest,
    query: TargetQuery,
    ground: Grounder<'_>,
    deadline: Deadline,
    revision_changed: bool,
    index_dir: PathBuf,
) -> Result<Result<ImplementationReport, SearchError>, StoreError> {
    let mut walk = Walk::new(snapshot, ground, deadline);
    let mut collector = Collector::new(request.format, request.limit, request.budget_bytes);
    let targets = walk.targets(query)?;
    // A type is only implemented in its own language. Without one language, any unread file may
    // matter.
    let language = targets
        .first()
        .map(|(_, hit)| hit.language)
        .filter(|&language| targets.iter().all(|(_, hit)| hit.language == language));
    let missing = missing_in_scope(&snapshot.coverage, language);
    if request.strict && missing > 0 {
        return Ok(Err(SearchError::MissingExtractions(missing)));
    }
    let skipped = &walk.ground.files.skipped;
    let incomplete = revision_changed
        || missing > 0
        || walk.capped
        || walk.timed_out
        || skipped.stale_files > 0
        || skipped.invalid_index_entries > 0;
    let resolution = match targets.len() {
        2.. => Resolution::Ambiguous,
        _ if incomplete || implicit_go(&targets) => Resolution::Incomplete,
        1 => Resolution::Resolved,
        _ if partial_in_scope(&snapshot.coverage, None) > 0 => Resolution::Incomplete,
        _ => Resolution::Unresolved,
    };
    if let [(row, hit)] = targets.as_slice() {
        walk.implementations(row, hit, request.depth, &mut collector)?;
    }
    let partial = snapshot
        .coverage
        .iter()
        .filter(|(candidate, _)| language.is_none_or(|language| language == **candidate))
        .any(|(_, counts)| counts.missing() + counts.partial + counts.failed > 0);
    Ok(finish(
        walk,
        collector,
        targets.into_iter().map(|(_, hit)| hit).collect(),
        resolution,
        request.strict,
        (revision_changed, partial),
        index_dir,
    ))
}

/// Go types satisfy an interface without naming it, which no base hint records.
fn implicit_go(targets: &[(CallDefinition, SymbolHit)]) -> bool {
    targets.iter().any(|(_, hit)| {
        hit.language == Language::Go
            && matches!(hit.kind, SymbolKind::Interface | SymbolKind::Method)
    })
}

fn finish(
    walk: Walk<'_, '_, '_>,
    mut collector: Collector<Implementation>,
    targets: Vec<SymbolHit>,
    resolution: Resolution,
    strict: bool,
    (revision_changed, partial): (bool, bool),
    index_dir: PathBuf,
) -> Result<ImplementationReport, SearchError> {
    let skipped = walk.ground.files.skipped;
    if strict && skipped.stale_files > 0 {
        return Err(SearchError::Stale(skipped.stale_files));
    }
    if walk.timed_out {
        collector.time_out();
    }
    let mut collected = collector.finish(usize::from(walk.capped));
    if walk.capped {
        collected
            .truncation
            .reason
            .get_or_insert(TruncationReason::CandidateCap);
    }
    let snapshot = walk.snapshot;
    let freshness = if revision_changed || skipped.stale_files > 0 {
        Freshness::Stale
    } else if partial || skipped.invalid_index_entries > 0 || walk.timed_out || walk.capped {
        Freshness::Partial
    } else {
        Freshness::Fresh
    };
    Ok(ImplementationReport {
        generation: snapshot.generation.id,
        revision: snapshot.generation.revision.clone(),
        freshness,
        worktree_notice: None,
        resolution,
        targets,
        results: collected.hits,
        truncation: collected.truncation,
        skipped,
        coverage: snapshot.coverage.clone(),
        index_dir,
        budget_used: collected.used,
    })
}
