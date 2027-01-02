use super::DispatchContext;
use crate::{
    GraphParams, GraphRequestError, QueryParams,
    wire::{ErrorCode, ResponseEnvelope, ResponsePayload},
};
use rhumbly_search::query::{Pattern, QueryError, QueryRequest, query_with_projection};
use std::{path::Path, time::Duration};

pub(super) fn graph(
    ctx: &DispatchContext<'_>,
    id: &str,
    root: &Path,
    mut params: GraphParams,
) -> ResponseEnvelope {
    params.timeout_ms = timeout(ctx, params.timeout_ms);
    match crate::graph::run(root, &params, Some(ctx.graph_cache)) {
        Ok(fields) => ResponseEnvelope::success(id, None, ResponsePayload::Graph { fields }),
        Err(error) => {
            let code = match error {
                GraphRequestError::InvalidOptions
                | GraphRequestError::MissingNode
                | GraphRequestError::OutsidePath
                | GraphRequestError::NodeNotFound
                | GraphRequestError::AmbiguousNode => ErrorCode::InvalidRequest,
                GraphRequestError::Timeout => ErrorCode::Timeout,
                GraphRequestError::Unavailable => ErrorCode::StaleSnapshot,
                GraphRequestError::Search(ref error) => super::errors::map_search(error),
                GraphRequestError::Index(ref index) => super::errors::map_index(index),
                _ => ErrorCode::Internal,
            };
            ResponseEnvelope::error(id, code, error.to_string())
        }
    }
}

pub(super) fn query(
    ctx: &DispatchContext<'_>,
    id: &str,
    root: &Path,
    params: QueryParams,
) -> ResponseEnvelope {
    let pattern = match Pattern::parse(&params.pattern) {
        Ok(pattern) => pattern,
        Err(error) => {
            return ResponseEnvelope::error(id, ErrorCode::InvalidRequest, error.to_string());
        }
    };
    let request = QueryRequest {
        pattern,
        revision: params.revision,
        limit: params.limit,
        budget_bytes: params.budget_bytes,
        timeout: Duration::from_millis(timeout(ctx, params.timeout_ms)),
        strict: params.strict,
    };
    match query_with_projection(root, &request, Some(ctx.graph_cache)) {
        Ok(report) => match serde_json::to_value(&report) {
            Ok(fields) => ResponseEnvelope::success(
                id,
                None,
                ResponsePayload::Query {
                    fields,
                    compact: crate::render_query_text(&report),
                },
            ),
            Err(error) => ResponseEnvelope::error(id, ErrorCode::Internal, error.to_string()),
        },
        Err(error) => {
            let code = match &error {
                QueryError::Search(error) => super::errors::map_search(error),
                QueryError::Index(error) => super::errors::map_index(error),
                QueryError::SnapshotTimeout => ErrorCode::Timeout,
                QueryError::RevisionUnavailable | QueryError::StaleRevision => {
                    ErrorCode::StaleSnapshot
                }
                QueryError::Revision(_) | QueryError::InvalidTimeout => ErrorCode::InvalidRequest,
                QueryError::Graph(_) => ErrorCode::Internal,
            };
            ResponseEnvelope::error(id, code, error.to_string())
        }
    }
}

fn timeout(ctx: &DispatchContext<'_>, requested: u64) -> u64 {
    let default = u64::try_from(ctx.config.request_timeout.as_millis()).unwrap_or(u64::MAX);
    requested.min(default)
}
