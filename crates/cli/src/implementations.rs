use crate::{bounded, diagnostics::SnapshotNotes, output::Output};
use rhumbly_search::{
    DEFAULT_BUDGET_BYTES, DEFAULT_LIMIT, DEFAULT_TIMEOUT, MAX_BUDGET_BYTES, MAX_LIMIT,
    TruncationReason,
    implementations::{ImplementationRequest, MAX_DEPTH, MAX_TIMEOUT_MS, find_implementations},
};
use std::{io::Write, path::Path, time::Duration};

#[derive(clap::Args)]
pub(super) struct ImplementationArgs {
    /// Exact name, qualified name, or source identity @path:name_byte_start.
    query: String,
    /// Maximum number of hierarchy edges to follow.
    #[arg(long, default_value_t = 1, value_parser = |text: &str| bounded(text, MAX_DEPTH))]
    depth: usize,
    /// Maximum number of results.
    #[arg(long, default_value_t = DEFAULT_LIMIT, value_parser = |text: &str| bounded(text, MAX_LIMIT))]
    limit: usize,
    /// Byte budget for the results array.
    #[arg(long, default_value_t = DEFAULT_BUDGET_BYTES, value_parser = |text: &str| bounded(text, MAX_BUDGET_BYTES))]
    budget: usize,
    /// Require the published revision to match HEAD or a full Git object ID.
    #[arg(long)]
    rev: Option<String>,
    /// Stop after this many milliseconds and report incomplete results.
    #[arg(long, value_name = "MS", default_value_t = DEFAULT_TIMEOUT.as_millis() as u64,
        value_parser = clap::value_parser!(u64).range(1..=MAX_TIMEOUT_MS))]
    timeout: u64,
    /// Refuse stale files or missing extraction coverage.
    #[arg(long)]
    strict: bool,
}

impl ImplementationArgs {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let request = ImplementationRequest {
            query: self.query,
            depth: self.depth,
            limit: self.limit,
            budget_bytes: self.budget,
            format: output.budget_format(),
            strict: self.strict,
            timeout: Duration::from_millis(self.timeout),
            revision: self.rev,
        };
        let report = find_implementations(repo, &request)?;
        SnapshotNotes {
            skipped: &report.skipped,
            has_worktree_notice: report.worktree_notice.is_some(),
            coverage: &report.coverage,
            language: None,
            index_dir: &report.index_dir,
            timed_out: report.truncation.reason == Some(TruncationReason::QueryTimeout),
        }
        .warn();
        output.implementations(&request, &report)
    }
}
