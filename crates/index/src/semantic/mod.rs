//! Execute explicitly trusted SCIP producers and import their workspace facts.

mod artifact;
mod environment;
mod php;
mod plan;
mod process;
mod report;
mod runner;
use rhumbly_workspace::rustup;
mod source;
mod tool_copy;
mod tools;

use crate::{IndexError, IndexReport, WalkLimits, create_index_dir, index};
use plan::Plan;
pub use report::{LanguageReport, Report, Status};
use rhumbly_core::{Language, RelativePath};
use rhumbly_workspace::{WalkedFile, Workspace, discover, walk};
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use thiserror::Error;
use tools::ToolPaths;

pub const DEFAULT_TIMEOUT_SECONDS: u64 = 600;
pub const MAX_TIMEOUT_SECONDS: u64 = 3600;

#[derive(Debug)]
pub struct Options {
    pub languages: Vec<Language>,
    pub trust_tool: bool,
    pub allow_network: bool,
    pub setup: bool,
    pub timeout: Duration,
    pub tool_overrides: Vec<(String, PathBuf)>,
    pub cancel: Option<Arc<AtomicBool>>,
}

#[derive(Debug, Error)]
pub enum SemanticError {
    #[error("semantic indexing requires --trust-tool; would run: {0}")]
    TrustRequired(String),
    #[error("--semantic-setup requires --allow-network for Composer dependency installation")]
    SetupNetwork,
    #[error("semantic indexing was cancelled")]
    Cancelled,
    #[error("semantic timeout must be between 1 and {MAX_TIMEOUT_SECONDS} seconds")]
    InvalidTimeout,
    #[error("{detail}")]
    InvalidTool { detail: String },
    #[error(
        "workspace source changed during semantic indexing at {0:?}; no generated SCIP was ingested"
    )]
    SourceChanged(RelativePath),
    #[error("could not safely fingerprint or copy workspace path {0:?}")]
    UnsupportedSource(RelativePath),
    #[error("semantic source inspection exceeded workspace limits")]
    SourceLimit,
    #[error("semantic workspace I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Config(#[from] rhumbly_workspace::LspSettingsError),
    #[error(transparent)]
    Workspace(#[from] rhumbly_workspace::WorkspaceError),
    #[error(transparent)]
    Git(#[from] rhumbly_workspace::git::GitReadError),
    #[error(transparent)]
    Index(#[from] IndexError),
}

struct Runner<'a> {
    workspace: &'a Workspace,
    files: &'a [WalkedFile],
    options: &'a Options,
    limits: &'a WalkLimits,
    tools: BTreeMap<String, PathBuf>,
    paths: ToolPaths<'a>,
    temp_root: PathBuf,
    cache: PathBuf,
}

/// Publish a structural generation and import any SCIP produced by trusted tools.
pub fn index_semantic(
    start: &Path,
    limits: &WalkLimits,
    options: &Options,
) -> Result<(IndexReport, Report), SemanticError> {
    let workspace = discover(start)?;
    let files = walk(&workspace, limits)?.files;
    let plans = plan::detect(&files, &options.languages);
    let paths = ToolPaths::new(&workspace, env::var_os("PATH").as_deref());
    let overrides = paths.overrides(tools::config_path().as_deref(), &options.tool_overrides)?;
    let tools = paths.selected(&plans, options.setup, overrides);
    validate(options, &plans, &tools)?;
    let structural = index(&workspace.root, limits)?;
    if !plans.iter().any(|plan| plan.detected) {
        return Ok((structural, Report::from_plans(plans)));
    }
    let (temp_root, session) = runtime_directories(&workspace, &paths)?;
    environment::create_home(session.path())?;
    let runner = Runner {
        workspace: &workspace,
        files: &files,
        options,
        limits,
        tools,
        paths,
        temp_root,
        cache: session.path().to_owned(),
    };
    let report = runner.execute(plans, structural.generation)?;
    Ok((structural, report))
}

fn runtime_directories(
    workspace: &Workspace,
    paths: &ToolPaths<'_>,
) -> Result<(PathBuf, tempfile::TempDir), SemanticError> {
    let storage = create_index_dir(workspace)?;
    let temp_root = if storage.starts_with(&workspace.root) {
        let directory = env::temp_dir().canonicalize()?;
        if !paths.outside(&directory) {
            return Err(io::Error::other("OS temporary directory is inside the workspace").into());
        }
        directory
    } else {
        storage.clone()
    };
    let cache = storage.join("semantic-cache");
    fs::create_dir_all(&cache)?;
    if !cache.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("semantic cache must be a non-symlink directory").into());
    }
    let session = tempfile::Builder::new()
        .prefix("session-")
        .tempdir_in(cache)?;
    Ok((temp_root, session))
}

fn validate(
    options: &Options,
    plans: &[Plan],
    resolved: &BTreeMap<String, PathBuf>,
) -> Result<(), SemanticError> {
    if !options.trust_tool {
        let selected: Vec<_> = tools::candidates(plans, options.setup)
            .map(|(key, name)| {
                let label = if key == "composer" {
                    "composer install"
                } else {
                    name
                };
                match resolved.get(key) {
                    Some(path) => format!("{label} ({path:?})"),
                    None => format!("{label} (unavailable)"),
                }
            })
            .collect();
        let selected = if selected.is_empty() {
            "none (no matching manifests)".to_owned()
        } else {
            selected.join(", ")
        };
        return Err(SemanticError::TrustRequired(selected));
    }
    if options.setup && !options.allow_network {
        return Err(SemanticError::SetupNetwork);
    }
    if !(Duration::from_secs(1)..=Duration::from_secs(MAX_TIMEOUT_SECONDS))
        .contains(&options.timeout)
    {
        return Err(SemanticError::InvalidTimeout);
    }
    Ok(())
}

impl Runner<'_> {
    fn execute(
        &self,
        plans: Vec<Plan>,
        generation: crate::GenerationId,
    ) -> Result<Report, SemanticError> {
        let deadline = Instant::now() + self.options.timeout;
        let before = source::snapshot(self.workspace, self.files, self.limits)?;
        let mut runs = Vec::new();
        for plan in plans {
            runs.push(self.run(plan, deadline));
            if !plan.detected {
                continue;
            }
            self.check_source(&before)?;
        }
        let mut languages = Vec::new();
        for (mut report, artifact) in runs {
            if let Some(artifact) = artifact {
                match artifact.verified_bytes() {
                    Ok(bytes) => report.import(self.workspace, &bytes, generation)?,
                    Err(error) => report.fail(error.to_string()),
                }
            }
            languages.push(report);
        }
        Ok(Report {
            partial: languages.iter().any(|report| report.partial),
            languages,
        })
    }

    fn check_source(&self, before: &source::Snapshot) -> Result<(), SemanticError> {
        let after_files = source::observed_files(self.workspace, self.limits)?;
        let after = source::snapshot(self.workspace, &after_files, self.limits)?;
        if let Some(path) = source::changed(before, &after) {
            return Err(SemanticError::SourceChanged(path));
        }
        if self
            .options
            .cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return Err(SemanticError::Cancelled);
        }
        Ok(())
    }

    fn executable(&self, key: &str) -> Option<&Path> {
        self.tools.get(key).map(PathBuf::as_path)
    }
}

#[cfg(test)]
mod tests;
