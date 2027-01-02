//! Shared one-shot and daemon graph views.

pub(crate) mod cache;
mod compact;
mod health;
mod views;

use cache::GraphCache;
use rhumbly_core::{Certainty, Freshness, needs_terminal_escape};
use rhumbly_graph::{Direction, GraphError, GraphFilter, GraphLimits, GraphProjection};
use rhumbly_index::{IndexError, PublishedState, read_published_graph};
use rhumbly_search::{SearchError, WorktreeCheck, query::QueryProjection};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use thiserror::Error;

pub const MAX_GRAPH_DEPTH: usize = 32;
pub const MAX_GRAPH_RESULTS: usize = 500;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphMode {
    Summary,
    Schema,
    Aggregate,
    Neighborhood,
    Cycles,
    Health,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphDirection {
    Outbound,
    Inbound,
    Both,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GraphParams {
    pub mode: GraphMode,
    pub node: Option<String>,
    pub direction: GraphDirection,
    pub depth: usize,
    pub limit: usize,
    pub path: Option<String>,
    pub min_certainty: Option<String>,
    pub strict: bool,
    pub timeout_ms: u64,
}

#[derive(Debug, Error)]
pub enum GraphRequestError {
    #[error(transparent)]
    Index(#[from] IndexError),
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error("graph query timed out")]
    Timeout,
    #[error("graph unavailable; run `rhumbly index`")]
    Unavailable,
    #[error(transparent)]
    Search(#[from] SearchError),
    #[error("missing graph generation")]
    MissingGeneration,
    #[error("graph node is outside the selected path")]
    OutsidePath,
    #[error("graph node not found")]
    NodeNotFound,
    #[error("graph node name is ambiguous; use a node ID or narrow --path")]
    AmbiguousNode,
    #[error("--node is required for neighborhood mode")]
    MissingNode,
    #[error("invalid graph bounds or minimum certainty")]
    InvalidOptions,
}

pub fn graph_view(root: &Path, params: &GraphParams) -> Result<Value, GraphRequestError> {
    run(root, params, None)
}

pub(crate) fn run(
    root: &Path,
    params: &GraphParams,
    cache: Option<&GraphCache>,
) -> Result<Value, GraphRequestError> {
    let max_timeout_ms = rhumbly_search::query::MAX_TIMEOUT_MS;
    if !(1..=max_timeout_ms).contains(&params.timeout_ms)
        || !(1..=MAX_GRAPH_DEPTH).contains(&params.depth)
        || !(1..=MAX_GRAPH_RESULTS).contains(&params.limit)
    {
        return Err(GraphRequestError::InvalidOptions);
    }
    let deadline = Instant::now() + Duration::from_millis(params.timeout_ms);
    let filter = graph_filter(params)?;
    let (graph, drift, path_matched) = load(root, deadline, params.strict, cache, &filter)?;
    let freshness = drift.freshness(Freshness::Fresh);
    let generation = graph
        .generation()
        .ok_or(GraphRequestError::MissingGeneration)?;
    let (mode, mut fields) = view(&graph, params, &filter)?;
    remaining(deadline)?;
    let view_truncated = fields["truncated"].as_bool().unwrap_or(false);
    fields["nodes_truncated"] = json!(graph.nodes_truncated());
    fields["edges_truncated"] = json!(graph.edges_truncated());
    fields["truncated"] =
        json!(view_truncated || graph.nodes_truncated() || graph.edges_truncated());
    fields["mode"] = json!(mode);
    fields["generation"] = json!(generation.id);
    fields["revision"] = json!(generation.revision);
    fields["freshness"] = json!(freshness);
    let notes = rhumbly_search::query::GraphCoverageNote::for_projection(&graph);
    if !notes.is_empty() {
        fields["coverage_notes"] = json!(notes);
    }
    let mut notices: Vec<String> = drift.notice().into_iter().collect();
    if !path_matched && let Some(path) = &params.path {
        notices.push(format!(
            "--path `{}` matches no indexed file",
            escaped(path)
        ));
    }
    if !notices.is_empty() {
        fields["notices"] = json!(notices);
    }
    Ok(fields)
}

fn graph_filter(params: &GraphParams) -> Result<GraphFilter, GraphRequestError> {
    Ok(GraphFilter {
        path_prefix: params
            .path
            .as_deref()
            .map(rhumbly_search::compile_path_filter)
            .transpose()
            .map_err(|_| GraphRequestError::InvalidOptions)?,
        min_certainty: params
            .min_certainty
            .as_deref()
            .map(str::parse::<Certainty>)
            .transpose()
            .map_err(|_| GraphRequestError::InvalidOptions)?,
        ..GraphFilter::default()
    })
}

fn view(
    graph: &GraphProjection,
    params: &GraphParams,
    filter: &GraphFilter,
) -> Result<(&'static str, Value), GraphRequestError> {
    let GraphParams { depth, limit, .. } = *params;
    Ok(match params.mode {
        GraphMode::Schema => ("schema", views::schema(graph, filter)),
        GraphMode::Summary => ("summary", views::summary(graph, filter, limit)),
        GraphMode::Aggregate => ("aggregate", views::aggregate(graph, filter, depth, limit)),
        GraphMode::Health => ("health", health::view(graph, filter, depth, limit)),
        GraphMode::Cycles => ("cycles", views::cycles(graph, filter, depth, limit)),
        GraphMode::Neighborhood => {
            let node = params
                .node
                .as_deref()
                .ok_or(GraphRequestError::MissingNode)?;
            let direction = match params.direction {
                GraphDirection::Outbound => Direction::Outbound,
                GraphDirection::Inbound => Direction::Inbound,
                GraphDirection::Both => Direction::Both,
            };
            (
                "neighborhood",
                views::neighborhood(graph, filter, node, direction, depth, limit)?,
            )
        }
    })
}

fn load(
    root: &Path,
    deadline: Instant,
    strict: bool,
    cache: Option<&GraphCache>,
    filter: &GraphFilter,
) -> Result<(Arc<GraphProjection>, WorktreeCheck, bool), GraphRequestError> {
    let state = read_published_graph(root, remaining(deadline)?, |workspace, snapshot| {
        let drift = WorktreeCheck::compare(
            workspace,
            &snapshot.generation,
            &snapshot.files,
            deadline.saturating_duration_since(Instant::now()),
            |path| {
                filter
                    .path_prefix
                    .as_ref()
                    .is_none_or(|filter| filter.matches(path))
            },
        );
        if let Err(error) = drift.enforce(strict) {
            return Ok(Err(error.into()));
        }
        let projection = match cache.filter(|_| {
            filter.path_prefix.is_none() && drift.freshness(Freshness::Fresh) == Freshness::Fresh
        }) {
            Some(cache) => cache.project(&workspace.root, snapshot),
            None => GraphProjection::from_snapshot_in_workspace(
                snapshot,
                &workspace.root,
                GraphLimits::from_environment(),
            )
            .map(Arc::new),
        };
        let path_matched = filter.path_prefix.as_ref().is_none_or(|path_filter| {
            snapshot
                .files
                .iter()
                .any(|file| path_filter.matches(&file.path))
        });
        match projection {
            Err(GraphError::Store(error)) => Err(error),
            result => Ok(result
                .map(|graph| (graph, drift, path_matched))
                .map_err(GraphRequestError::from)),
        }
    })?;
    let PublishedState::Available { snapshot, .. } = state else {
        return Err(GraphRequestError::Unavailable);
    };
    snapshot
}

fn remaining(deadline: Instant) -> Result<Duration, GraphRequestError> {
    let duration = deadline.saturating_duration_since(Instant::now());
    if duration.is_zero() {
        return Err(GraphRequestError::Timeout);
    }
    Ok(duration)
}

pub fn render_graph_text(fields: &Value) -> String {
    let freshness = match fields["freshness"].as_str() {
        Some("fresh") => Freshness::Fresh,
        Some("partial") => Freshness::Partial,
        Some("stale") => Freshness::Stale,
        _ => Freshness::Unavailable,
    };
    let mut text = String::new();
    for notice in fields["notices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        text.push_str(notice);
        text.push('\n');
    }
    text.push_str(&compact::render(
        fields["mode"].as_str().unwrap_or(""),
        freshness,
        fields,
    ));
    text
}

pub(crate) fn escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if needs_terminal_escape(character) {
            escaped.push_str(&character.escape_unicode().to_string());
        } else {
            escaped.push(character);
        }
    }
    escaped
}
