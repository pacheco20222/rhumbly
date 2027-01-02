use crate::{TimeoutArg, bounded, output::Output};
use rhumbly_search::{
    DEFAULT_BUDGET_BYTES, DEFAULT_LIMIT, MAX_BUDGET_BYTES, MAX_LIMIT,
    impact::{ImpactRequest, impact_with_format},
};
use std::{io::Write, path::Path};

#[derive(clap::Args)]
pub(super) struct ImpactArgs {
    /// Base Git commit-ish for the comparison.
    #[arg(long, default_value = "HEAD", allow_hyphen_values = true)]
    base: String,

    /// Maximum caller distance, between 1 and 3.
    #[arg(long, default_value_t = 1, value_parser = |text: &str| bounded(text, 3))]
    depth: usize,

    /// Maximum number of changed files, changed symbols, and distinct dependents.
    #[arg(long, default_value_t = DEFAULT_LIMIT, value_parser = |text: &str| bounded(text, MAX_LIMIT))]
    limit: usize,

    /// Byte budget for the complete report, including uncertainty and the final newline.
    #[arg(long, default_value_t = DEFAULT_BUDGET_BYTES, value_parser = |text: &str| bounded(text, MAX_BUDGET_BYTES))]
    budget: usize,

    /// Require a fresh published index with extraction coverage.
    #[arg(long)]
    strict: bool,

    #[command(flatten)]
    timeout: TimeoutArg,
}

impl ImpactArgs {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let request = ImpactRequest {
            base: self.base,
            depth: self.depth,
            limit: self.limit,
            budget_bytes: self.budget,
            strict: self.strict,
            timeout: self.timeout.get(),
        };
        let report = impact_with_format(repo, &request, output.budget_format())?;
        let observed = crate::traces::observations_for_impact(repo, &report)?;
        if self.strict && observed.observations.iter().any(|row| row.stale) {
            anyhow::bail!("strict impact query refuses stale runtime observations");
        }
        output.impact(&report, &observed, self.budget)
    }
}
