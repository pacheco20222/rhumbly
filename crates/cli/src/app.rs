use crate::{
    DEFAULT_LIMIT, MAX_BUDGET_BYTES, MAX_LIMIT, TimeoutArg, bounded,
    output::{Output, OutputFormat},
};
use rhumbly_search::{ApplicationRequest, DEFAULT_BUDGET_BYTES, application};
use std::{io::Write, path::Path};

#[derive(clap::Args)]
pub(super) struct AppArgs {
    /// Literal substring in a fact name or target.
    query: Option<String>,
    /// Select HEAD or the exact revision of the published generation.
    #[arg(long)]
    rev: Option<String>,
    /// Filter by a versioned adapter ID.
    #[arg(long)]
    adapter: Option<String>,
    /// Filter by a fact category, such as route or container_image.
    #[arg(long)]
    category: Option<String>,
    /// Filter by a repository-relative file, directory or glob.
    #[arg(long, value_parser = crate::path_arg::portable_path)]
    path: Option<String>,
    /// Maximum number of facts.
    #[arg(long, default_value_t = DEFAULT_LIMIT, value_parser = |text: &str| bounded(text, MAX_LIMIT))]
    limit: usize,
    /// Hard limit on the printed bytes. Facts that do not fit are left out.
    #[arg(long, default_value_t = DEFAULT_BUDGET_BYTES, value_parser = |text: &str| bounded(text, MAX_BUDGET_BYTES))]
    budget: usize,
    /// Refuse a stale generation in the inspected scope.
    #[arg(long)]
    strict: bool,
    /// Include supported adapter constructs and unsupported frameworks in compact output.
    #[arg(long)]
    describe: bool,
    #[command(flatten)]
    timeout: TimeoutArg,
}

impl AppArgs {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let response = application(&ApplicationRequest {
            repo: repo.to_owned(),
            revision: self.rev,
            query: self.query,
            adapter: self.adapter,
            category: self.category,
            path_prefix: self
                .path
                .as_deref()
                .map(rhumbly_search::compile_path_filter)
                .transpose()?,
            limit: self.limit,
            strict: self.strict,
            timeout: self.timeout.get(),
            include_handler_locations: !matches!(output.format(), OutputFormat::Compact),
        })?;
        output.app(response, self.describe, (self.limit, self.budget))
    }
}
