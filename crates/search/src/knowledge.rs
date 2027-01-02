//! FR-13 project knowledge grounded in one published generation (FR-11).
mod citations;
mod scan;

pub use rhumbly_adapters::knowledge::KnowledgeKind;
use rhumbly_adapters::knowledge::{KnowledgeItem, serialize_range};
use rhumbly_core::{ByteRange, Certainty, ContentHash, Freshness, RelativePath, Revision};
use rhumbly_index::{PublishedState, read_published, read_published_calls};
use rhumbly_store::GenerationId;
use rhumbly_workspace::PathFilter;
use serde::Serialize;
use std::{path::Path, time::Duration};

use crate::{
    DEFAULT_LIMIT, DEFAULT_TIMEOUT, MAX_LIMIT, MAX_PATTERN_BYTES, MAX_TIMEOUT_SECS, SearchError,
    deadline::Deadline,
};

#[derive(Clone, Debug)]
pub struct KnowledgeRequest {
    pub query: Option<String>,
    pub kind: Option<KnowledgeKind>,
    pub path_prefix: Option<PathFilter>,
    pub include_citations: bool,
    pub limit: usize,
    pub strict: bool,
    pub timeout: Duration,
    /// Optional exact revision of the published generation.
    pub revision: Option<Revision>,
}

impl Default for KnowledgeRequest {
    fn default() -> Self {
        Self {
            query: None,
            kind: None,
            path_prefix: None,
            include_citations: false,
            limit: DEFAULT_LIMIT,
            strict: false,
            timeout: DEFAULT_TIMEOUT,
            revision: None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct KnowledgeResponse {
    pub generation: Option<GenerationId>,
    pub revision: Option<Revision>,
    pub freshness: Freshness,
    #[serde(skip)]
    pub worktree_notice: Option<String>,
    #[serde(skip)]
    pub unmatched_path: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub partial_reasons: Vec<crate::CoverageReason>,
    pub results: Vec<KnowledgeResult>,
    pub stale_files: usize,
    pub revision_changed: bool,
    pub truncated: bool,
}

impl KnowledgeResponse {
    fn unavailable() -> Self {
        Self {
            generation: None,
            revision: None,
            freshness: Freshness::Unavailable,
            worktree_notice: None,
            unmatched_path: None,
            partial_reasons: Vec::new(),
            results: Vec::new(),
            stale_files: 0,
            revision_changed: false,
            truncated: false,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct KnowledgeResult {
    #[serde(flatten)]
    pub item: KnowledgeItem,
    pub path: RelativePath,
    #[serde(serialize_with = "serialize_hash")]
    pub file_hash: ContentHash,
    pub revision: Option<Revision>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<CitationTarget>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CitationTarget {
    pub qualified_name: String,
    pub path: RelativePath,
    #[serde(serialize_with = "serialize_hash")]
    pub file_hash: ContentHash,
    #[serde(serialize_with = "serialize_range")]
    pub byte_range: ByteRange,
    pub revision: Option<Revision>,
    pub extractor: String,
    pub certainty: Certainty,
}

fn serialize_hash<S: serde::Serializer>(
    hash: &ContentHash,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_str(hash)
}

/// Extracts knowledge on demand from the published generation. A requested revision
/// must match that generation; historical source is unavailable in schema 8.
pub fn knowledge(
    start: &Path,
    request: &KnowledgeRequest,
) -> Result<KnowledgeResponse, SearchError> {
    if !(1..=MAX_LIMIT).contains(&request.limit) {
        return Err(SearchError::LimitOutOfRange);
    }
    if request
        .query
        .as_ref()
        .is_some_and(|query| query.len() > MAX_PATTERN_BYTES)
    {
        return Err(SearchError::PatternTooLong);
    }
    let timeout = request.timeout.min(Duration::from_secs(MAX_TIMEOUT_SECS));
    let deadline = Deadline::after(timeout);
    let state = if request.include_citations {
        read_published_calls(start, timeout, |workspace, snapshot| {
            let mut run = scan::Scan::new(
                workspace,
                &snapshot.generation,
                &snapshot.files,
                request,
                deadline,
            );
            if let Err(error) = run.check_worktree(&snapshot.generation) {
                return Ok(Err(error));
            }
            run.collect();
            citations::link(&mut run, snapshot)?;
            Ok(Ok(run.finish()))
        })?
    } else {
        match read_published(start)? {
            PublishedState::Available {
                workspace,
                snapshot: (generation, files),
            } => {
                let mut run = scan::Scan::new(&workspace, &generation, &files, request, deadline);
                run.check_worktree(&generation)?;
                run.collect();
                let snapshot = Ok(run.finish());
                PublishedState::Available {
                    workspace,
                    snapshot,
                }
            }
            PublishedState::Unavailable(workspace) => PublishedState::Unavailable(workspace),
            PublishedState::RootMismatch {
                workspace,
                index_dir,
            } => PublishedState::RootMismatch {
                workspace,
                index_dir,
            },
        }
    };
    finalize(state, request.strict)
}

fn finalize(
    state: PublishedState<Result<KnowledgeResponse, SearchError>>,
    strict: bool,
) -> Result<KnowledgeResponse, SearchError> {
    let response = match state {
        PublishedState::Available { snapshot, .. } => snapshot?,
        PublishedState::Unavailable(_) if strict => return Err(SearchError::NoPublishedIndex),
        PublishedState::Unavailable(_) => KnowledgeResponse {
            worktree_notice: Some(crate::NO_INDEX_NOTICE.to_owned()),
            ..KnowledgeResponse::unavailable()
        },
        PublishedState::RootMismatch { index_dir, .. } => {
            return Err(SearchError::RootMismatch(index_dir));
        }
    };
    if strict && response.freshness == Freshness::Stale {
        if response.revision_changed {
            return Err(SearchError::KnowledgeRevisionStale);
        }
        return Err(SearchError::Stale(response.stale_files));
    }
    Ok(response)
}
