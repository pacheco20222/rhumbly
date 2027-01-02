mod convert;
mod match_exec;
mod with_exec;

use super::{FILE_CAP, ROW_CAP, node_only, scope, structural_only};
use crate::{
    SearchError,
    calls::{pack::Pack, source::Grounder},
    deadline::Deadline,
    query::{
        Evaluation, GraphCoverageNote, OutputRow, QueryError, QueryMatch, QueryReport,
        QueryRequest, QueryTruncation, Stage, ValueSource,
        clauses::Access,
        values::{edge_value, node_value},
    },
    symbols::{missing_in_scope, partial_in_scope},
};
use convert::{emit_output, to_query_edge, to_query_node};
use match_exec::{MatchContext, run_match_stage};
use rhumbly_core::{Freshness, Revision};
use rhumbly_graph::{GraphLimits, GraphProjection, NodeId};
use rhumbly_store::{CallSnapshot, StoreError};
use rhumbly_workspace::Workspace;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use with_exec::{WithContext, run_with_stage};

#[derive(Clone)]
pub(super) enum PipelineVal {
    Null,
    Node(NodeId),
    Edge { index: usize, reversed: bool },
    EdgeList(Vec<(usize, bool)>),
    Scalar(Value),
}

#[derive(Clone, Default)]
pub(super) struct PipelineRow {
    pub(super) bindings: BTreeMap<String, PipelineVal>,
    pub(super) last_chain: Option<QueryMatch>,
}

pub(super) struct RowBindings<'a> {
    pub(super) graph: &'a GraphProjection,
    pub(super) revision: Option<&'a Revision>,
    pub(super) row: &'a PipelineRow,
}

impl ValueSource for RowBindings<'_> {
    fn value(&self, access: &Access) -> Value {
        match self.row.bindings.get(&access.alias) {
            None | Some(PipelineVal::Null) => Value::Null,
            Some(PipelineVal::Node(id)) => {
                let Some(node) = self.graph.node(id) else {
                    return Value::Null;
                };
                let qnode = to_query_node(&access.alias, node, self.revision);
                node_value(&qnode, access.property)
            }
            Some(PipelineVal::Edge { index, reversed }) => {
                let Some(edge) = self.graph.edges().get(*index) else {
                    return Value::Null;
                };
                let Some(qedge) = to_query_edge(edge, *reversed, self.revision) else {
                    return Value::Null;
                };
                edge_value(&qedge, access.property)
            }
            Some(PipelineVal::EdgeList(list)) => Value::Array(
                list.iter()
                    .filter_map(|&(index, reversed)| {
                        let edge = self.graph.edges().get(index)?;
                        let qedge = to_query_edge(edge, reversed, self.revision)?;
                        Some(edge_value(&qedge, access.property))
                    })
                    .collect(),
            ),
            Some(PipelineVal::Scalar(value)) => value.clone(),
        }
    }

    fn path(&self) -> Option<&QueryMatch> {
        self.row.last_chain.as_ref()
    }
}

pub(crate) fn run(
    workspace: &Workspace,
    snapshot: &CallSnapshot<'_>,
    request: &QueryRequest,
    deadline: Deadline,
    provider: Option<&dyn crate::query::QueryProjection>,
) -> Result<Result<QueryReport, QueryError>, StoreError> {
    let languages = scope(request);
    let structural = structural_only(request);
    let in_scope = |path: &rhumbly_core::RelativePath| {
        if structural || languages.len() == 1 {
            rhumbly_core::language_for_path(path).is_some_and(|lang| languages.contains(&lang))
        } else {
            true
        }
    };
    let drift = crate::WorktreeCheck::compare(
        workspace,
        &snapshot.generation,
        &snapshot.files,
        deadline.remaining(),
        in_scope,
    );
    if let Err(error) = drift.enforce(request.strict) {
        return Ok(Err(error.into()));
    }
    let missing: usize = languages
        .iter()
        .map(|&lang| missing_in_scope(&snapshot.coverage, Some(lang)))
        .sum();
    let partial: usize = languages
        .iter()
        .map(|&lang| partial_in_scope(&snapshot.coverage, Some(lang)))
        .sum();
    if request.strict && missing > 0 {
        return Ok(Err(SearchError::MissingExtractions(missing).into()));
    }

    let mut ground = Grounder::new(
        &workspace.root,
        &snapshot.files,
        snapshot.generation.revision.as_ref(),
    );
    let mut verified_paths = BTreeSet::new();
    let mut stale_files = 0;
    for file in snapshot.files.iter().take(FILE_CAP) {
        if deadline.expired() {
            break;
        }
        if file
            .content_hash
            .is_none_or(|hash| ground.files.load(&file.path, hash))
        {
            verified_paths.insert(&file.path);
        } else if in_scope(&file.path) {
            stale_files += 1;
        }
    }
    if request.strict && stale_files > 0 {
        return Ok(Err(SearchError::Stale(stale_files).into()));
    }

    // A projection includes hash-verified workspace enrichment. Bypass the cache
    // if this query could not verify the source for all published files.
    let cacheable = !structural
        && languages.len() != 1
        && drift.freshness(Freshness::Fresh) == Freshness::Fresh
        && ground.files.skipped.stale_files == 0
        && snapshot.files.len() <= FILE_CAP
        && workspace.revision == snapshot.generation.revision;
    if deadline.expired() {
        return Err(StoreError::Interrupted);
    }
    let loaded = match provider.filter(|_| cacheable) {
        _ if node_only(request) => {
            GraphProjection::file_and_symbol_nodes(snapshot, GraphLimits::from_environment())
                .map(Arc::new)
        }
        Some(provider) => provider.project(&workspace.root, snapshot),
        None => GraphProjection::from_snapshot_in_workspace(
            snapshot,
            &workspace.root,
            GraphLimits::from_environment(),
        )
        .map(Arc::new),
    };
    let projection = match loaded {
        Ok(projection) => projection,
        Err(rhumbly_graph::GraphError::Store(err)) => return Err(err),
        Err(err) => return Ok(Err(QueryError::Graph(err))),
    };

    let mut reasons = BTreeSet::new();
    if snapshot.files.len() > FILE_CAP {
        reasons.insert("file_cap");
    }
    if projection.nodes_truncated() {
        reasons.insert("node_cap");
    }
    if projection.edges_truncated() {
        reasons.insert("edge_cap");
    }
    let mut timed_out = deadline.expired();
    let revision = snapshot.generation.revision.as_ref();
    let mut rows = vec![PipelineRow::default()];

    for stage in &request.pattern.stages {
        if timed_out {
            break;
        }
        match stage {
            Stage::Match { .. } => {
                let mut ctx = MatchContext {
                    graph: &projection,
                    verified_paths: &verified_paths,
                    revision,
                    deadline,
                    row_cap: ROW_CAP,
                    expansions_left: Some(ROW_CAP.saturating_mul(4)),
                    reasons: &mut reasons,
                    timed_out: &mut timed_out,
                };
                rows = run_match_stage(&mut ctx, rows, stage);
            }
            Stage::With {
                projection: with_proj,
                order,
                limit,
                predicate,
            } => {
                let mut ctx = WithContext {
                    graph: &projection,
                    revision,
                    deadline,
                    row_cap: ROW_CAP,
                    reasons: &mut reasons,
                    timed_out: &mut timed_out,
                };
                rows = run_with_stage(&mut ctx, rows, with_proj, order, *limit, predicate.as_ref());
            }
        }
    }

    let coverage = snapshot
        .coverage
        .iter()
        .filter(|(language, _)| languages.contains(language))
        .map(|(language, coverage)| (language.as_str(), coverage.clone()))
        .collect();

    Ok(finish_pipeline(
        request,
        &projection,
        revision,
        rows,
        coverage,
        missing,
        partial,
        stale_files,
        workspace.revision != snapshot.generation.revision,
        reasons,
        timed_out,
    )
    .map(|mut report| {
        report.freshness = drift.freshness(report.freshness);
        report.notices.extend(drift.notice());
        report
    }))
}

#[allow(clippy::too_many_arguments)]
fn finish_pipeline(
    request: &QueryRequest,
    graph: &GraphProjection,
    revision: Option<&Revision>,
    rows: Vec<PipelineRow>,
    coverage: BTreeMap<&'static str, rhumbly_store::LanguageCoverage>,
    missing: usize,
    partial: usize,
    stale_files: usize,
    head_changed: bool,
    mut reasons: BTreeSet<&'static str>,
    timed_out: bool,
) -> Result<QueryReport, QueryError> {
    let pattern = &request.pattern;
    let mut pack = Pack::new(pattern.limit(request.limit), request.budget_bytes);
    let mut results = Vec::new();
    let mut projected = Vec::new();
    let columns = pattern.columns();

    if !timed_out {
        if pattern.buffers() {
            let mut evaluation = Evaluation::default();
            for row in &rows {
                let bindings = RowBindings {
                    graph,
                    revision,
                    row,
                };
                if !evaluation.collect(pattern, &bindings) {
                    reasons.insert("query_memory_cap");
                    break;
                }
            }
            for output in evaluation.finish(pattern) {
                if pack.reason.is_some() {
                    break;
                }
                emit_output(output, &mut pack, &mut results, &mut projected);
            }
        } else {
            for row in &rows {
                if pack.reason.is_some() {
                    break;
                }
                let bindings = RowBindings {
                    graph,
                    revision,
                    row,
                };
                if let Some(proj_row) = pattern.project(&bindings) {
                    emit_output(
                        OutputRow::Projected(proj_row),
                        &mut pack,
                        &mut results,
                        &mut projected,
                    );
                } else if let Some(path) = bindings.path() {
                    emit_output(
                        OutputRow::Path(path.clone()),
                        &mut pack,
                        &mut results,
                        &mut projected,
                    );
                }
            }
        }
    }

    let freshness = if head_changed || stale_files > 0 {
        Freshness::Stale
    } else if missing + partial > 0 || coverage.values().any(|coverage| coverage.failed > 0) {
        Freshness::Partial
    } else {
        Freshness::Fresh
    };
    if timed_out {
        reasons.insert("query_timeout");
    }
    if let Some(reason) = pack.reason {
        reasons.insert(reason.as_str());
    }
    let reason = if timed_out {
        Some("query_timeout")
    } else {
        pack.reason
            .map(|r| r.as_str())
            .or_else(|| reasons.first().copied())
    };
    Ok(QueryReport {
        generation: graph.generation().map(|g| g.id),
        revision: revision.cloned(),
        freshness,
        notices: Vec::new(),
        results,
        truncation: QueryTruncation {
            reason,
            reasons: reasons.into_iter().collect(),
            omitted_results: pack.omitted,
            omitted_is_lower_bound: reason.is_some(),
        },
        budget_used: pack.used,
        coverage,
        coverage_notes: GraphCoverageNote::for_projection(graph),
        missing_extractions: missing,
        partial_extractions: partial,
        stale_files,
        invalid_index_entries: 0,
        rows: columns.as_ref().map(|_| projected),
        columns,
    })
}
