mod errors;
mod graph;
mod lsp;
mod queries;

use crate::{
    auth::SessionToken,
    cancel::{CancellationGuard, CancellationRegistry},
    config::ValidatedConfig,
    lsp_pool::LspPool,
    wire::{
        DaemonCommand, ErrorCode, IndexParams, RequestEnvelope, ResponseEnvelope, ResponsePayload,
        SCHEMA_VERSION, SnapshotMeta,
    },
};
use rhumbly_core::Freshness;
use rhumbly_index::WalkLimits;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

const MAX_REQUEST_ID_LEN: usize = 128;

pub(crate) struct DispatchContext<'a> {
    pub(crate) graph_cache: &'a crate::graph::cache::GraphCache,
    pub(crate) config: &'a ValidatedConfig,
    pub(crate) token: &'a SessionToken,
    pub(crate) cancellation: &'a Arc<CancellationRegistry>,
    pub(crate) shutdown_flag: &'a Arc<AtomicBool>,
    pub(crate) started_at: Instant,
    pub(crate) lsp_pool: &'a Arc<LspPool>,
}

/// Answers one frame, and says whether it presented the session token.
pub(crate) fn dispatch_raw(ctx: &DispatchContext<'_>, raw: &[u8]) -> (ResponseEnvelope, bool) {
    let request: RequestEnvelope = match serde_json::from_slice(raw) {
        Ok(req) => req,
        Err(err) => {
            let response = ResponseEnvelope::error(
                "",
                ErrorCode::InvalidRequest,
                format!("invalid JSON request: {err}"),
            );
            return (response, false);
        }
    };
    let authenticated = ctx
        .token
        .verify(request.auth_token.as_deref().unwrap_or(""));
    (dispatch_request(ctx, request), authenticated)
}

pub(crate) fn dispatch_request(
    ctx: &DispatchContext<'_>,
    request: RequestEnvelope,
) -> ResponseEnvelope {
    let req_id = request.request_id.clone();
    let supplied = request.auth_token.as_deref().unwrap_or("");
    if !ctx.token.verify(supplied) {
        return ResponseEnvelope::error(
            req_id,
            ErrorCode::Unauthorized,
            "invalid or missing token",
        );
    }
    if let Err(err) = validate_envelope(&request) {
        return ResponseEnvelope::error(req_id, ErrorCode::InvalidRequest, err);
    }
    let target_root = match resolve_target_root(ctx.config, request.repo_path.as_deref()) {
        Ok(root) => root,
        Err(err) => return ResponseEnvelope::error(req_id, ErrorCode::InvalidRequest, err),
    };
    let guard = match ctx.cancellation.register(&req_id) {
        Ok(guard) => guard,
        Err(err) => {
            return ResponseEnvelope::error(req_id, ErrorCode::InvalidRequest, err.to_string());
        }
    };
    execute_command(ctx, &req_id, &target_root, request.command, &guard)
}

fn validate_envelope(request: &RequestEnvelope) -> Result<(), String> {
    if request.schema_version != SCHEMA_VERSION {
        return Err(format!(
            "unsupported schema_version {} (expected {SCHEMA_VERSION})",
            request.schema_version
        ));
    }
    if request.request_id.is_empty()
        || request.request_id.len() > MAX_REQUEST_ID_LEN
        || request.request_id.bytes().any(|b| b.is_ascii_control())
    {
        return Err(format!(
            "request_id must be 1..={MAX_REQUEST_ID_LEN} non-control bytes"
        ));
    }
    Ok(())
}

fn resolve_target_root(
    config: &ValidatedConfig,
    requested: Option<&Path>,
) -> Result<PathBuf, String> {
    let Some(requested) = requested else {
        return Ok(config.repo_root.clone());
    };
    let candidate = if requested.is_relative() {
        config.repo_root.join(requested)
    } else {
        requested.to_path_buf()
    };
    let canonical = fs::canonicalize(&candidate)
        .map_err(|err| format!("invalid repo_path {requested:?}: {err}"))?;
    if !canonical.starts_with(&config.repo_root) {
        return Err("repo_path escapes configured repo_root".to_owned());
    }
    let workspace = rhumbly_workspace::discover(&canonical).map_err(|err| err.to_string())?;
    if workspace.root != config.repo_root {
        return Err("repo_path resolves outside pinned workspace root".to_owned());
    }
    Ok(workspace.root)
}

fn execute_command(
    ctx: &DispatchContext<'_>,
    req_id: &str,
    target_root: &Path,
    command: DaemonCommand,
    guard: &CancellationGuard<'_>,
) -> ResponseEnvelope {
    if guard.is_cancelled() {
        return ResponseEnvelope::error(req_id, ErrorCode::Cancelled, "request cancelled");
    }
    let resp = match command {
        DaemonCommand::Ping => ResponseEnvelope::success(
            req_id,
            None,
            ResponsePayload::Pong {
                pid: std::process::id(),
                uptime_ms: u64::try_from(ctx.started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
                repo_root: rhumbly_core::simplified(&ctx.config.repo_root)
                    .display()
                    .to_string(),
            },
        ),
        DaemonCommand::Status => run_status(req_id, target_root),
        DaemonCommand::Index(params) => run_index(req_id, target_root, params),
        DaemonCommand::Search(params) => {
            queries::run_search(req_id, target_root, params, ctx.config.request_timeout)
        }
        DaemonCommand::Symbol(params) => {
            queries::run_symbol(req_id, target_root, params, ctx.config.request_timeout)
        }
        DaemonCommand::Context(params) => {
            queries::run_context(req_id, target_root, params, ctx.config.request_timeout)
        }
        DaemonCommand::Graph(params) => graph::graph(ctx, req_id, target_root, params),
        DaemonCommand::Query(params) => graph::query(ctx, req_id, target_root, params),
        DaemonCommand::Semantic(params) => lsp::run_semantic(ctx, req_id, &params),
        DaemonCommand::Diagnostics(params) => lsp::run_diagnostics(ctx, req_id, &params),
        DaemonCommand::Cancel {
            request_id: target_id,
        } => {
            let was_active = ctx.cancellation.cancel(&target_id);
            ResponseEnvelope::success(
                req_id,
                None,
                ResponsePayload::CancelledAck {
                    target_request_id: target_id,
                    was_active,
                },
            )
        }
        DaemonCommand::Shutdown => {
            ctx.shutdown_flag.store(true, Ordering::SeqCst);
            ResponseEnvelope::success(
                req_id,
                None,
                ResponsePayload::ShutdownAck {
                    shutting_down: true,
                },
            )
        }
    };
    if guard.is_cancelled() {
        return ResponseEnvelope::error(req_id, ErrorCode::Cancelled, "request cancelled");
    }
    resp
}

fn run_status(req_id: &str, root: &Path) -> ResponseEnvelope {
    match rhumbly_index::status(root) {
        Ok(report) => {
            let snapshot = SnapshotMeta {
                generation: report.generation,
                revision: report.revision.as_ref().map(|r| r.as_str().to_owned()),
                freshness: report.freshness.as_str().to_owned(),
            };
            let payload = ResponsePayload::Status {
                revision_changed: report.revision_changed,
                added: report.added,
                modified: report.modified,
                unstable: report.unstable,
                deleted: report.deleted,
                added_paths: report
                    .added_paths
                    .iter()
                    .map(|p| p.as_str().to_owned())
                    .collect(),
                modified_paths: report
                    .modified_paths
                    .iter()
                    .map(|p| p.as_str().to_owned())
                    .collect(),
                deleted_paths: report
                    .deleted_paths
                    .iter()
                    .map(|p| p.as_str().to_owned())
                    .collect(),
                too_deep: report.too_deep,
                reason: report.reason.map(|r| r.as_str().to_owned()),
                remedy: report.remedy,
            };
            ResponseEnvelope::success(req_id, Some(snapshot), payload)
        }
        Err(err) => ResponseEnvelope::error(req_id, errors::map_index(&err), err.to_string()),
    }
}

fn clamped_walk_limits(params: IndexParams) -> WalkLimits {
    let defaults = WalkLimits::default();
    WalkLimits {
        max_files: params
            .max_files
            .map_or(defaults.max_files, |v| v.min(defaults.max_files)),
        max_file_bytes: params
            .max_file_bytes
            .map_or(defaults.max_file_bytes, |v| v.min(defaults.max_file_bytes)),
        max_total_bytes: params
            .max_total_bytes
            .map_or(defaults.max_total_bytes, |v| {
                v.min(defaults.max_total_bytes)
            }),
        ..defaults
    }
}

fn run_index(req_id: &str, root: &Path, params: IndexParams) -> ResponseEnvelope {
    let limits = clamped_walk_limits(params);
    match rhumbly_index::index(root, &limits) {
        Ok(report) => {
            let snapshot = SnapshotMeta {
                generation: Some(report.generation),
                revision: report.revision.as_ref().map(|r| r.as_str().to_owned()),
                freshness: Freshness::Fresh.as_str().to_owned(),
            };
            let payload = ResponsePayload::Index {
                files_indexed: report.files_indexed,
                oversized: report.oversized,
                unreadable: report.unreadable,
                changed_during_index: report.changed_during_index,
                elapsed_ms: u64::try_from(report.elapsed_ms).unwrap_or(u64::MAX),
                maintenance_warnings: report.maintenance_warnings,
            };
            ResponseEnvelope::success(req_id, Some(snapshot), payload)
        }
        Err(err) => ResponseEnvelope::error(req_id, errors::map_index(&err), err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_params_are_clamped_to_walk_limit_defaults() {
        let defaults = WalkLimits::default();
        let clamped = clamped_walk_limits(IndexParams {
            max_files: Some(usize::MAX),
            max_file_bytes: Some(u64::MAX),
            max_total_bytes: Some(u64::MAX),
        });
        assert_eq!(clamped.max_files, defaults.max_files);
        assert_eq!(clamped.max_file_bytes, defaults.max_file_bytes);
        assert_eq!(clamped.max_total_bytes, defaults.max_total_bytes);

        let narrowed = clamped_walk_limits(IndexParams {
            max_files: Some(10),
            max_file_bytes: Some(256),
            max_total_bytes: Some(1024),
        });
        assert_eq!(narrowed.max_files, 10);
        assert_eq!(narrowed.max_file_bytes, 256);
        assert_eq!(narrowed.max_total_bytes, 1024);
    }
}
