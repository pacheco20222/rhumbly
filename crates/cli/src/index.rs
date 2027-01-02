use crate::{Output, output};
use clap::Args;
use rhumbly_index::{WalkLimits, semantic};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Args)]
pub(crate) struct IndexArgs {
    /// Import a prebuilt SCIP protobuf after indexing.
    #[arg(long, value_name = "PATH", conflicts_with = "semantic")]
    scip: Option<PathBuf>,
    /// Run installed SCIP indexers. In MCP, requires startup with --trust-semantic-index.
    #[arg(long)]
    semantic: bool,
    /// Restrict semantic indexing to these languages.
    #[arg(long, requires = "semantic", value_delimiter = ',', value_parser = ["rust", "csharp", "php", "typescript", "javascript", "python", "go"])]
    semantic_languages: Vec<String>,
    /// Trust selected indexers and the project code they can execute with your permissions.
    #[arg(long, requires = "semantic")]
    trust_tool: bool,
    /// Enable dependency resolution during semantic indexing. Offline settings are advisory.
    #[arg(long, requires = "semantic")]
    allow_network: bool,
    /// Install missing PHP dependencies in the temporary project copy.
    #[arg(long, requires = "semantic")]
    semantic_setup: bool,
    /// Override an installed semantic tool with LANGUAGE=/absolute/path (or composer=/absolute/path).
    #[arg(long = "semantic-tool", requires = "semantic", value_parser = parse_tool_override)]
    semantic_tools: Vec<(String, PathBuf)>,
    /// Shared wall-clock budget in seconds for semantic indexers.
    #[arg(long, requires = "semantic", default_value_t = semantic::DEFAULT_TIMEOUT_SECONDS, value_parser = clap::value_parser!(u64).range(1..=semantic::MAX_TIMEOUT_SECONDS))]
    semantic_timeout: u64,
}

impl IndexArgs {
    pub(crate) fn run(
        self,
        repo: &Path,
        output: &mut Output<impl std::io::Write>,
        mcp_trusted: bool,
    ) -> anyhow::Result<()> {
        let limits = WalkLimits::default();
        if self.semantic {
            let cancel = if mcp_trusted {
                None
            } else {
                let flag = Arc::new(AtomicBool::new(false));
                let signal = Arc::clone(&flag);
                ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))?;
                Some(flag)
            };
            let options = semantic::Options {
                languages: self
                    .semantic_languages
                    .iter()
                    .map(|language| language.parse())
                    .collect::<Result<_, _>>()?,
                trust_tool: self.trust_tool || mcp_trusted,
                allow_network: self.allow_network,
                setup: self.semantic_setup,
                timeout: Duration::from_secs(self.semantic_timeout),
                tool_overrides: self.semantic_tools,
                cancel,
            };
            let (report, semantic) = semantic::index_semantic(repo, &limits, &options)?;
            warn(&report);
            return output.index(&report, None, Some(&semantic));
        }
        if let Some(path) = &self.scip {
            let metadata = std::fs::symlink_metadata(path).map_err(|error| {
                anyhow::anyhow!("could not inspect SCIP file {path:?}: {error}")
            })?;
            anyhow::ensure!(
                metadata.is_file(),
                "SCIP path {path:?} must be a regular non-symlink file"
            );
        }
        let report = rhumbly_index::index(repo, &limits)?;
        warn(&report);
        let scip = self
            .scip
            .as_deref()
            .map(|path| rhumbly_index::import_scip(repo, path))
            .transpose()?;
        output.index(&report, scip.as_ref(), None)
    }
}

fn warn(report: &rhumbly_index::IndexReport) {
    for warning in &report.maintenance_warnings {
        crate::diagnostics::say(format!("warning: {}", output::escaped(warning)));
    }
}

fn parse_tool_override(value: &str) -> Result<(String, PathBuf), &'static str> {
    let (key, path) = value
        .split_once('=')
        .ok_or("expected LANGUAGE=/absolute/path")?;
    Ok((key.to_owned(), PathBuf::from(path)))
}
