use crate::output::{Output, escaped};
use rhumbly_core::RelativePath;
use rhumbly_index::{GcOptions, HealthStatus};
use std::{io::Write, num::NonZeroU32, path::Path};

#[derive(clap::Args)]
pub(crate) struct StatusArgs {
    /// Include per-language extraction coverage and workspace manifests.
    #[arg(long)]
    coverage: bool,

    /// Include staged, unstaged, and untracked Git paths.
    #[arg(long)]
    git: bool,

    /// Maximum Git paths to include (1-1000).
    #[arg(long, default_value_t = 200, value_parser = clap::value_parser!(u32).range(1..=1000))]
    limit: u32,

    /// Check index and syntax extraction status for 1 to 100 repository-relative files.
    #[arg(
        long = "path",
        value_name = "FILE",
        value_parser = crate::path_arg::relative_path,
        conflicts_with_all = ["coverage", "git"]
    )]
    paths: Vec<RelativePath>,
}

impl StatusArgs {
    pub(crate) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        if !self.paths.is_empty() {
            let report = rhumbly_index::status_paths(repo, &self.paths)?;
            return output.status_paths(&report);
        }
        let report = if self.coverage {
            rhumbly_index::status_with_coverage(repo)?
        } else {
            rhumbly_index::status(repo)?
        };
        if self.git {
            let workspace = rhumbly_workspace::discover(repo)?;
            let git = rhumbly_workspace::git::status(&workspace, self.limit as usize)?;
            output.status_with_git(&report, &git)?;
        } else {
            output.status(&report)?;
        }
        Ok(())
    }
}

#[derive(clap::Args)]
pub(crate) struct GcArgs {
    /// Maximum generations to retain, including the active generation.
    #[arg(long, default_value_t = rhumbly_store::RETAINED_GENERATIONS)]
    keep_generations: NonZeroU32,

    /// Checkpoint the WAL and compact the database after pruning.
    #[arg(long)]
    vacuum: bool,

    /// Report what would be pruned without modifying the index.
    #[arg(long)]
    dry_run: bool,
}

pub(crate) fn doctor(repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
    let report = rhumbly_index::doctor(repo)?;
    output.doctor(&report)?;
    anyhow::ensure!(
        report.status != HealthStatus::Unhealthy,
        "index health check failed"
    );
    Ok(())
}

impl GcArgs {
    pub(crate) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let report = rhumbly_index::gc(
            repo,
            GcOptions {
                keep_generations: self.keep_generations,
                vacuum: self.vacuum,
                dry_run: self.dry_run,
            },
        )?;
        output.gc(&report)?;
        for warning in &report.warnings {
            eprintln!("error: {}", escaped(warning));
        }
        anyhow::ensure!(
            report.warnings.is_empty(),
            "pruning committed but SQLite maintenance failed"
        );
        Ok(())
    }
}
