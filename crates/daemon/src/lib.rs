//! Optional local warm daemon for Rhumbly (FR-14, §4).
//!
//! On Unix the IPC transport is a `0600` socket in a `0700` runtime directory. On Windows it is
//! loopback TCP, with the address and token files inside the user profile. Both have mandatory
//! per-session token authentication,
//! bounded JSONL framing, cooperative request cancellation, and bounded worker concurrency.
//! Retrieval and indexing always delegate directly to `rhumbly-index`, `rhumbly-search`, and
//! `rhumbly-context`.
#![forbid(unsafe_code)]

mod auth;
mod cancel;
mod client;
mod config;
mod dispatch;
mod error;
mod ipc;
mod lsp_outcome;
mod lsp_pool;
mod platform;
mod server;
pub mod wire;

pub use auth::{SessionToken, ct_eq};
pub use cancel::{CancellationGuard, CancellationRegistry};
pub use client::DaemonClient;
pub use config::{
    DEFAULT_IDLE_TIMEOUT, DEFAULT_MAX_CONCURRENT_REQUESTS, DEFAULT_MAX_FRAME_BYTES,
    DEFAULT_REQUEST_TIMEOUT, DaemonConfig, HARD_MAX_CONCURRENT_REQUESTS, HARD_MAX_FRAME_BYTES,
};
pub use error::DaemonError;
pub use lsp_outcome::{annotate_lsp_result, unavailable_lsp_result};
pub use lsp_pool::{LspPool, LspRequestConfig, LspSessionKey};
#[cfg(windows)]
pub use platform::write_new_token_file;
pub use server::{DaemonHandle, DaemonServer};
pub use wire::{
    DaemonCommand, DiagnosticsParams, ErrorCode, ErrorPayload, RequestEnvelope, ResponseEnvelope,
    ResponsePayload, SCHEMA_VERSION, SemanticParams, SnapshotMeta, WireDiagnosticSeverity,
    WireHierarchyDirection, WireSemanticOperation,
};

mod graph;
mod query_text;
pub use graph::{
    GraphDirection, GraphMode, GraphParams, GraphRequestError, MAX_GRAPH_DEPTH, MAX_GRAPH_RESULTS,
    graph_view, render_graph_text,
};
pub use wire::QueryParams;

pub fn render_query_text(report: &rhumbly_search::query::QueryReport) -> String {
    query_text::Text(report).to_string()
}

/// Says in terminal-safe compact text which files of each language are not fully parsed. Empty when
/// every file is.
pub fn extraction_coverage_text<'a>(
    coverage: impl Iterator<Item = (&'a str, &'a rhumbly_store::LanguageCoverage)>,
) -> String {
    query_text::extraction_coverage_text(coverage)
}

/// The socket used when none is given: `daemon/socket` in the index directory on Unix, and a
/// per-workspace directory under `%LOCALAPPDATA%` on Windows.
pub fn default_socket_path(index_dir: &std::path::Path) -> Result<std::path::PathBuf, DaemonError> {
    platform::default_socket_path(index_dir)
}
