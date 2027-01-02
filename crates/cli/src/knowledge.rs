use crate::{
    DEFAULT_LIMIT, MAX_LIMIT, bounded,
    output::{Output, coverage_header, escaped},
    timeout_seconds,
};
use rhumbly_core::Revision;
use rhumbly_search::{KnowledgeKind, KnowledgeRequest, knowledge};
use std::{fmt::Write as _, path::Path, time::Duration};

#[derive(clap::Args)]
pub(super) struct KnowledgeArgs {
    /// Match a case-insensitive substring of a knowledge item name.
    query: Option<String>,
    /// Require the published generation to match this full Git object ID.
    #[arg(long)]
    rev: Option<Revision>,
    /// Filter by knowledge item kind.
    #[arg(long)]
    kind: Option<KnowledgeKind>,
    /// Filter by a repository-relative file, directory or glob.
    #[arg(long, value_parser = crate::path_arg::portable_path)]
    path: Option<String>,
    /// Include backticked symbol citations and their candidate targets.
    #[arg(long)]
    citations: bool,
    /// Maximum number of results.
    #[arg(long, default_value_t = DEFAULT_LIMIT, value_parser = |text: &str| bounded(text, MAX_LIMIT))]
    limit: usize,
    /// Refuse stale snapshots.
    #[arg(long)]
    strict: bool,
    /// Wall-clock deadline in seconds.
    #[arg(long = "timeout", default_value_t = crate::DEFAULT_TIMEOUT.as_secs(), value_parser = timeout_seconds)]
    seconds: u64,
}

impl KnowledgeArgs {
    pub(super) fn run(
        self,
        repo: &Path,
        output: &mut Output<impl std::io::Write>,
    ) -> anyhow::Result<()> {
        let response = knowledge(
            repo,
            &KnowledgeRequest {
                query: self.query,
                revision: self.rev,
                kind: self.kind,
                path_prefix: self
                    .path
                    .as_deref()
                    .map(rhumbly_search::compile_path_filter)
                    .transpose()?,
                include_citations: self.citations,
                limit: self.limit,
                strict: self.strict,
                timeout: Duration::from_secs(self.seconds),
            },
        )?;
        let mut compact = format!(
            "knowledge: {}  {} results",
            coverage_header(response.freshness, &response.partial_reasons),
            response.results.len()
        );
        if response.truncated {
            compact.push_str("  truncated");
        }
        for result in &response.results {
            write!(
                compact,
                "\n{}:{}  {}  {}",
                escaped(result.path.as_str()),
                result.item.byte_range.start(),
                result.item.kind.as_str(),
                escaped(&result.item.qualified_name)
            )?;
            for target in &result.targets {
                write!(
                    compact,
                    "\n  candidate  {}:{}  {}",
                    escaped(target.path.as_str()),
                    target.byte_range.start(),
                    escaped(&target.qualified_name)
                )?;
            }
        }
        output.emit_path_filtered(
            "rhumbly.knowledge.v1",
            response.unmatched_path.as_deref(),
            response.worktree_notice.clone(),
            &response,
            format_args!("{compact}"),
        )
    }
}
