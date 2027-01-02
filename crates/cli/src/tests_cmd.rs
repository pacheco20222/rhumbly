use crate::{TimeoutArg, bounded, output::Output};
use rhumbly_search::{
    DEFAULT_BUDGET_BYTES, DEFAULT_LIMIT, MAX_BUDGET_BYTES, MAX_LIMIT,
    impact::{ImpactRequest, affected_with_format},
};
use std::{io::Write, path::Path};

#[derive(clap::Args)]
pub(super) struct TestsArgs {
    /// List tests the working-tree diff may affect. This command does not run them.
    #[arg(long, required = true, action = clap::ArgAction::SetTrue)]
    affected: bool,

    /// Base Git commit-ish for the comparison. `--diff` is the same flag.
    #[arg(
        long,
        visible_alias = "diff",
        default_value = "HEAD",
        allow_hyphen_values = true
    )]
    base: String,

    /// Maximum caller distance, between 1 and 3.
    #[arg(long, default_value_t = 1, value_parser = |text: &str| bounded(text, 3))]
    depth: usize,

    /// Maximum number of changed files, changed symbols, and distinct dependents.
    #[arg(long, default_value_t = DEFAULT_LIMIT, value_parser = |text: &str| bounded(text, MAX_LIMIT))]
    limit: usize,

    /// Byte budget for the test report, including uncertainty and the final newline.
    #[arg(long, default_value_t = DEFAULT_BUDGET_BYTES, value_parser = |text: &str| bounded(text, MAX_BUDGET_BYTES))]
    budget: usize,

    /// Require a fresh published index with extraction coverage.
    #[arg(long)]
    strict: bool,

    #[command(flatten)]
    timeout: TimeoutArg,
}

impl TestsArgs {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        if !self.affected {
            anyhow::bail!("rhumbly tests requires --affected");
        }
        let request = ImpactRequest {
            base: self.base,
            depth: self.depth,
            limit: self.limit,
            budget_bytes: self.budget,
            strict: self.strict,
            timeout: self.timeout.get(),
        };
        let report = affected_with_format(repo, &request, output.budget_format())?;
        output.affected(&report, self.budget)
    }
}
