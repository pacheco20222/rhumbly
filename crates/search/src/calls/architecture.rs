//! Bounded module architecture discovery over one published generation (FR-08).

mod graph;
mod scan;
mod snapshot;

use crate::{
    DEFAULT_BUDGET_BYTES, MAX_TIMEOUT_SECS, SearchError, deadline::Deadline, validate_bounds,
};
use rhumbly_core::{ByteRange, Certainty, Freshness, RelativePath, Revision};
use rhumbly_index::{GenerationId, IndexError, PublishedState, read_bounded_published_calls};
use rhumbly_store::StoreError;
use rhumbly_workspace::{WorkspaceError, git::GitReadError};
use serde::Serialize;
use std::{borrow::Cow, collections::BTreeSet, path::Path, time::Duration};
use thiserror::Error;

const FILE_CAP: u64 = 25_000;
const PATH_CAP: usize = 512;
/// Most modules, and most edges, one report holds whatever its limit.
pub const MAX_MODULES: usize = graph::GRAPH_CAP;
pub const MAX_TIMEOUT_MS: u64 = MAX_TIMEOUT_SECS * 1_000;

pub struct ArchitectureRequest {
    /// Optional Git commit selector for the published generation.
    pub rev: Option<String>,
    pub limit: usize,
    pub timeout: Duration,
    pub strict: bool,
}

#[derive(Debug, Error)]
pub enum ArchitectureError {
    #[error(transparent)]
    Search(#[from] SearchError),
    #[error(transparent)]
    Index(#[from] IndexError),
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    #[error("could not resolve --rev as a Git commit")]
    Revision(#[source] GitReadError),
    #[error("requested revision is unavailable in the published index; run `rhumbly index`")]
    RevisionUnavailable,
    #[error(
        "strict architecture query requires a current published index and completed freshness checks; run `rhumbly index`"
    )]
    StaleIndex,
    #[error("timeout must be between 1 and {MAX_TIMEOUT_MS} milliseconds")]
    TimeoutOutOfRange,
}

#[derive(Serialize)]
pub struct ArchitectureReport {
    pub level: &'static str,
    pub grouping: &'static str,
    pub generation: Option<GenerationId>,
    pub revision: Option<Revision>,
    pub freshness: Freshness,
    #[serde(skip)]
    pub worktree_notice: Option<String>,
    pub modules: Vec<Module>,
    pub edges: Vec<Dependency>,
    pub cycles: Vec<Vec<String>>,
    pub entrypoints: Vec<String>,
    pub fan_in: Vec<Hub>,
    pub fan_out: Vec<Hub>,
    pub truncation: Truncation,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub partial_reasons: Vec<crate::CoverageReason>,
    pub coverage: Coverage,
}

#[derive(Default, Serialize)]
pub struct Coverage {
    pub indexed_files: u64,
    /// Modules of the examined files, including those past the limit.
    pub modules: usize,
    pub workspace_checked: bool,
    pub missing_extractions: usize,
    pub partial_extractions: usize,
    pub examined_call_sites: usize,
}

#[derive(Serialize)]
pub struct Module {
    pub path: String,
    pub files: usize,
    /// Files of a supported programming language. The others are data, documents or configuration.
    pub code_files: usize,
}

#[derive(Serialize)]
pub struct Dependency {
    pub source: String,
    pub target: String,
    pub evidence_count: usize,
    pub inferred: usize,
    pub candidate: usize,
    pub evidence: Vec<Evidence>,
}

#[derive(Serialize)]
pub struct Evidence {
    pub certainty: Certainty,
    pub resolver: Cow<'static, str>,
    pub call_site: Anchor,
    pub target: Anchor,
}

#[derive(Serialize)]
pub struct Anchor {
    pub path: RelativePath,
    pub byte_range: ByteOffsets,
    pub file_hash: String,
    pub extractor: String,
}

#[derive(Serialize)]
pub struct ByteOffsets {
    pub start: u64,
    pub end: u64,
}

impl From<ByteRange> for ByteOffsets {
    fn from(range: ByteRange) -> Self {
        Self {
            start: range.start(),
            end: range.end(),
        }
    }
}

#[derive(Default, Serialize)]
pub struct Truncation {
    pub truncated: bool,
    pub reasons: BTreeSet<&'static str>,
}

impl Truncation {
    fn note(&mut self, reason: &'static str) {
        self.truncated = true;
        self.reasons.insert(reason);
    }
}

impl ArchitectureReport {
    fn new() -> Self {
        Self {
            level: "module",
            grouping: "inferred_parent_directory_suggestions",
            generation: None,
            revision: None,
            freshness: Freshness::Unavailable,
            worktree_notice: None,
            modules: Vec::new(),
            edges: Vec::new(),
            cycles: Vec::new(),
            entrypoints: Vec::new(),
            fan_in: Vec::new(),
            fan_out: Vec::new(),
            truncation: Truncation::default(),
            partial_reasons: Vec::new(),
            coverage: Coverage::default(),
        }
    }
}

#[derive(Serialize)]
pub struct Hub {
    pub path: String,
    pub degree: usize,
}

/// Discover suggested modules and bounded dependency evidence using the current pinned index.
pub fn architecture(
    start: &Path,
    request: &ArchitectureRequest,
) -> Result<ArchitectureReport, ArchitectureError> {
    validate_bounds(request.limit, DEFAULT_BUDGET_BYTES)?;
    if !(Duration::from_millis(1)..=Duration::from_millis(MAX_TIMEOUT_MS))
        .contains(&request.timeout)
    {
        return Err(ArchitectureError::TimeoutOutOfRange);
    }
    let deadline = Deadline::after(request.timeout);
    let result = read_bounded_published_calls(
        start,
        deadline.remaining(),
        FILE_CAP,
        |workspace, pinned| snapshot::run(workspace, pinned, request, deadline),
    );
    match result {
        Ok(PublishedState::Available { snapshot, .. }) => snapshot,
        Ok(PublishedState::RootMismatch { index_dir, .. }) => {
            Err(SearchError::RootMismatch(index_dir).into())
        }
        Ok(PublishedState::Unavailable(_)) if request.rev.is_some() => {
            Err(ArchitectureError::RevisionUnavailable)
        }
        Ok(PublishedState::Unavailable(_)) if request.strict => {
            Err(SearchError::NoPublishedIndex.into())
        }
        Ok(PublishedState::Unavailable(_)) => Ok(ArchitectureReport {
            worktree_notice: Some(crate::NO_INDEX_NOTICE.to_owned()),
            ..ArchitectureReport::new()
        }),
        Err(IndexError::Store(StoreError::Interrupted)) if !request.strict => {
            let mut report = ArchitectureReport::new();
            report.truncation.note("query_timeout");
            report.worktree_notice = crate::WorktreeCheck::incomplete().notice();
            Ok(report)
        }
        Err(error) => Err(error.into()),
    }
}
