//! Read-only relationship queries over a pinned published generation (FR-04).

pub(crate) mod clauses;
#[cfg(test)]
mod eval_tests;
mod parser;
mod pattern;
pub(crate) mod predicate;
pub(crate) mod projection;
#[cfg(test)]
mod tests;
pub(crate) mod values;

pub(crate) use pattern::{Chain, Direction, Hop, Node, Stage, glob};
pub use pattern::{EdgeKind, ParseError, Pattern};
pub(crate) use projection::{Evaluation, OutputRow};
#[cfg(test)]
pub(crate) use values::Bindings;
pub(crate) use values::ValueSource;

use crate::{SearchError, deadline::Deadline, validate_bounds};
use rhumbly_core::{
    ByteRange, Certainty, ContentHash, Freshness, RelativePath, Revision, SymbolKind,
};
use rhumbly_index::{GenerationId, IndexError, PublishedState, read_published_graph};
use rhumbly_workspace::git::{BaseTree, GitReadError};
use serde::Serialize;
use std::{collections::BTreeMap, path::Path, sync::Arc, time::Duration};
use thiserror::Error;

/// Timeout units and upper bound for the query CLI and MCP tool.
pub const MAX_TIMEOUT_MS: u64 = crate::MAX_TIMEOUT_SECS * 1000;

/// Labels and relationship types accepted by the read-only Cypher parser.
pub fn cypher_schema() -> (Vec<&'static str>, Vec<&'static str>) {
    (
        pattern::NODE_LABELS.to_vec(),
        pattern::RELATIONSHIP_TYPES
            .iter()
            .map(|kind| kind.as_str())
            .collect(),
    )
}

/// Graph query options.
pub struct QueryRequest {
    pub pattern: Pattern,
    pub revision: Option<String>,
    pub limit: usize,
    pub budget_bytes: usize,
    pub timeout: Duration,
    pub strict: bool,
}

#[derive(Debug, Error)]
pub enum QueryError {
    #[error(transparent)]
    Search(#[from] SearchError),
    #[error(transparent)]
    Index(#[from] IndexError),
    #[error(transparent)]
    Graph(#[from] rhumbly_graph::GraphError),
    #[error("could not resolve query revision: {0}")]
    Revision(#[from] GitReadError),
    #[error("the requested revision has no published generation in this workspace")]
    RevisionUnavailable,
    #[error("the published generation is stale: workspace HEAD changed; run `rhumbly index`")]
    StaleRevision,
    #[error(
        "query timed out before verifying the published generation; retry with more time or run `rhumbly index`"
    )]
    SnapshotTimeout,
    #[error("query timeout must be between 1 and {MAX_TIMEOUT_MS} milliseconds")]
    InvalidTimeout,
}

#[derive(Clone, Serialize)]
pub struct Evidence {
    pub revision: Option<Revision>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_opt_hash"
    )]
    pub file_hash: Option<ContentHash>,
    pub extractor: String,
    pub certainty: Certainty,
}

fn serialize_opt_hash<S: serde::Serializer>(
    hash: &Option<ContentHash>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match hash {
        Some(hash) => serializer.collect_str(hash),
        None => serializer.serialize_none(),
    }
}

#[derive(Clone, Serialize)]
pub struct Range {
    pub start: u64,
    pub end: u64,
}

impl From<ByteRange> for Range {
    fn from(range: ByteRange) -> Self {
        Self {
            start: range.start(),
            end: range.end(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryNodeKind {
    Symbol(SymbolKind),
    Node(rhumbly_graph::NodeKind),
}

impl QueryNodeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Symbol(kind) => kind.as_str(),
            Self::Node(kind) => kind.as_str(),
        }
    }
}

impl From<SymbolKind> for QueryNodeKind {
    fn from(kind: SymbolKind) -> Self {
        Self::Symbol(kind)
    }
}

impl Serialize for QueryNodeKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Clone, Serialize)]
pub struct QueryNode {
    pub alias: String,
    pub kind: QueryNodeKind,
    pub language: &'static str,
    pub name: String,
    pub qualified_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<RelativePath>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub byte_range: Option<Range>,
    pub provenance: Evidence,
}

#[derive(Clone, Serialize)]
pub struct QueryEdge {
    pub kind: EdgeKind,
    pub path: RelativePath,
    pub byte_range: Range,
    pub provenance: Evidence,
    pub resolution: &'static str,
    pub resolver: &'static str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reversed: bool,
}

#[derive(Clone, Serialize)]
pub struct QueryMatch {
    pub nodes: Vec<QueryNode>,
    pub edges: Vec<QueryEdge>,
}

#[derive(Default, Serialize)]
pub struct QueryTruncation {
    pub reason: Option<&'static str>,
    pub reasons: Vec<&'static str>,
    pub omitted_results: usize,
    pub omitted_is_lower_bound: bool,
}

#[derive(Serialize)]
pub struct QueryReport {
    pub generation: Option<GenerationId>,
    pub revision: Option<Revision>,
    pub freshness: Freshness,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    pub results: Vec<QueryMatch>,
    pub truncation: QueryTruncation,
    pub budget_used: usize,
    #[serde(serialize_with = "serialize_coverage")]
    pub coverage: BTreeMap<&'static str, rhumbly_store::LanguageCoverage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub coverage_notes: Vec<GraphCoverageNote>,
    pub missing_extractions: usize,
    pub partial_extractions: usize,
    pub stale_files: usize,
    pub invalid_index_entries: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<BTreeMap<String, serde_json::Value>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<String>>,
}

#[derive(Serialize)]
pub struct GraphCoverageNote {
    pub reason: &'static str,
    pub roots: Vec<String>,
    pub setting: &'static str,
    pub include_dependency_trees: bool,
}

impl GraphCoverageNote {
    pub fn for_projection(graph: &rhumbly_graph::GraphProjection) -> Vec<Self> {
        let roots = graph.excluded_dependency_roots();
        if roots.is_empty() {
            return Vec::new();
        }
        vec![Self {
            reason: "dependency_trees_excluded",
            roots: roots.iter().cloned().collect(),
            setting: rhumbly_graph::INCLUDE_DEPENDENCIES_SETTING,
            include_dependency_trees: false,
        }]
    }
}

fn serialize_coverage<S: serde::Serializer>(
    coverage: &BTreeMap<&'static str, rhumbly_store::LanguageCoverage>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    #[derive(Serialize)]
    struct Counts<'a> {
        files: usize,
        extracted: usize,
        partial: usize,
        failed: usize,
        #[serde(skip_serializing_if = "<[_]>::is_empty")]
        partial_paths: &'a [rhumbly_core::RelativePath],
        #[serde(skip_serializing_if = "<[_]>::is_empty")]
        failed_paths: &'a [rhumbly_core::RelativePath],
        #[serde(skip_serializing_if = "<[_]>::is_empty")]
        missing_paths: &'a [rhumbly_core::RelativePath],
    }

    let mut map = serializer.serialize_map(Some(coverage.len()))?;
    for (language, counts) in coverage {
        map.serialize_entry(
            language,
            &Counts {
                files: counts.files,
                extracted: counts.extracted,
                partial: counts.partial,
                failed: counts.failed,
                partial_paths: &counts.partial_paths,
                failed_paths: &counts.failed_paths,
                missing_paths: &counts.missing_paths,
            },
        )?;
    }
    map.end()
}

impl QueryReport {
    fn unavailable(pattern: &Pattern) -> Self {
        let columns = pattern.columns();
        Self {
            generation: None,
            revision: None,
            freshness: Freshness::Unavailable,
            notices: Vec::new(),
            results: Vec::new(),
            truncation: QueryTruncation::default(),
            budget_used: 0,
            coverage: BTreeMap::new(),
            coverage_notes: Vec::new(),
            missing_extractions: 0,
            partial_extractions: 0,
            stale_files: 0,
            invalid_index_entries: 0,
            rows: columns.as_ref().map(|_| Vec::new()),
            columns,
        }
    }
}

/// Supplies a projection for the workspace and call snapshot pinned by the query engine.
pub trait QueryProjection {
    fn project(
        &self,
        root: &Path,
        snapshot: &rhumbly_store::CallSnapshot<'_>,
    ) -> Result<Arc<rhumbly_graph::GraphProjection>, rhumbly_graph::GraphError>;
}

/// Executes a graph pattern in a single pinned snapshot without writing to the index.
pub fn query(start: &Path, request: &QueryRequest) -> Result<QueryReport, QueryError> {
    query_with_projection(start, request, None)
}

/// Executes a pattern using an optional shared graph projection provider.
pub fn query_with_projection(
    start: &Path,
    request: &QueryRequest,
    provider: Option<&dyn QueryProjection>,
) -> Result<QueryReport, QueryError> {
    validate_bounds(request.limit, request.budget_bytes)?;
    if !(Duration::from_millis(1)..=Duration::from_millis(MAX_TIMEOUT_MS))
        .contains(&request.timeout)
    {
        return Err(QueryError::InvalidTimeout);
    }
    let deadline = Deadline::after(request.timeout);
    let result = match read_published_graph(start, deadline.remaining(), |workspace, snapshot| {
        if let Err(error) =
            check_revision(workspace, snapshot.generation.revision.as_ref(), request)
        {
            return Ok(Err(error));
        }
        crate::calls::graph::run(workspace, snapshot, request, deadline, provider)
    }) {
        Err(IndexError::Store(rhumbly_store::StoreError::Interrupted)) => {
            if request.strict {
                return Err(QueryError::SnapshotTimeout);
            }
            return Ok(QueryReport {
                freshness: Freshness::Partial,
                notices: crate::WorktreeCheck::incomplete()
                    .notice()
                    .into_iter()
                    .collect(),
                truncation: QueryTruncation {
                    reason: Some("query_timeout"),
                    reasons: vec!["query_timeout"],
                    omitted_is_lower_bound: true,
                    ..QueryTruncation::default()
                },
                ..QueryReport::unavailable(&request.pattern)
            });
        }
        other => other?,
    };
    match result {
        PublishedState::Available {
            snapshot: Err(QueryError::RevisionUnavailable),
            ..
        } if !request.strict => Ok(QueryReport::unavailable(&request.pattern)),
        PublishedState::Available { snapshot, .. } => snapshot,
        PublishedState::Unavailable(_) if !request.strict => Ok(QueryReport {
            notices: vec![crate::NO_INDEX_NOTICE.to_owned()],
            ..QueryReport::unavailable(&request.pattern)
        }),
        PublishedState::Unavailable(_) => Err(SearchError::NoPublishedIndex.into()),
        PublishedState::RootMismatch { index_dir, .. } => {
            Err(SearchError::RootMismatch(index_dir).into())
        }
    }
}

fn check_revision(
    workspace: &rhumbly_workspace::Workspace,
    published: Option<&Revision>,
    request: &QueryRequest,
) -> Result<(), QueryError> {
    if let Some(revision) = &request.revision
        && Some(&BaseTree::resolve(workspace, revision)?.revision) != published
    {
        return Err(QueryError::RevisionUnavailable);
    }
    if request.strict && workspace.revision.as_ref() != published {
        return Err(QueryError::StaleRevision);
    }
    Ok(())
}
