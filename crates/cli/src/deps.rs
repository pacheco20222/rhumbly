use crate::{DEFAULT_LIMIT, MAX_LIMIT, TimeoutArg, bounded, output::Output};
use rhumbly_core::Revision;
use rhumbly_search::cross_repo::{CrossRepoRequest, Ecosystem};
use std::{io::Write, path::Path};

#[derive(clap::Args)]
pub(super) struct DepsArgs {
    /// Filter by package or service name substring.
    query: Option<String>,
    /// Select the full Git revision of the published generation.
    #[arg(long)]
    rev: Option<Revision>,
    /// Include only this package or contract ecosystem.
    #[arg(long, value_enum)]
    ecosystem: Option<EcosystemArg>,
    /// Filter by a repository-relative file, directory or glob.
    #[arg(long, value_parser = crate::path_arg::portable_path)]
    path: Option<String>,
    /// Include only unresolved local references.
    #[arg(long)]
    unresolved: bool,
    /// Maximum facts to return.
    #[arg(long, default_value_t = DEFAULT_LIMIT, value_parser = |text: &str| bounded(text, MAX_LIMIT))]
    limit: usize,
    /// Refuse a stale snapshot.
    #[arg(long)]
    strict: bool,
    #[command(flatten)]
    timeout: TimeoutArg,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum EcosystemArg {
    Cargo,
    Composer,
    Dotnet,
    Npm,
    Go,
    Python,
    Contract,
}

impl From<EcosystemArg> for Ecosystem {
    fn from(value: EcosystemArg) -> Self {
        match value {
            EcosystemArg::Cargo => Self::Cargo,
            EcosystemArg::Composer => Self::Composer,
            EcosystemArg::Dotnet => Self::Dotnet,
            EcosystemArg::Go => Self::Go,
            EcosystemArg::Npm => Self::Npm,
            EcosystemArg::Python => Self::Python,
            EcosystemArg::Contract => Self::Contract,
        }
    }
}

impl DepsArgs {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let report = rhumbly_search::cross_repo(&CrossRepoRequest {
            repo: repo.to_owned(),
            revision: self.rev,
            query: self.query,
            ecosystem: self.ecosystem.map(Into::into),
            path_prefix: self
                .path
                .as_deref()
                .map(rhumbly_search::compile_path_filter)
                .transpose()?,
            only_unresolved: self.unresolved,
            limit: self.limit,
            strict: self.strict,
            timeout: self.timeout.get(),
        })?;
        output.deps(&report)
    }
}
