//! Bounded, local-only OTLP trace ingestion and observation listing.

use crate::output::Output;
use clap::Subcommand;
use rhumbly_core::RelativePath;
use rhumbly_index::{PublishedState, open_published_store, read_workspace_store};
use rhumbly_search::{
    calls::{CallReport, CallResults},
    impact::ImpactReport,
};
use rhumbly_workspace::discover;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

mod mapping;
mod otlp;
mod source;
mod span_name;

const DEFAULT_LIST_LIMIT: usize = 200;
const MAX_LIST_LIMIT: usize = 1_000;
const MAPPING_TIME_LIMIT: Duration = Duration::from_secs(30);

#[derive(Subcommand)]
pub(super) enum TraceCommand {
    /// Ingest one bounded OTLP JSON trace file.
    Ingest(IngestArgs),
    /// List runtime observations separately from static facts.
    List(ListArgs),
}

#[derive(clap::Args)]
pub(super) struct IngestArgs {
    /// OTLP JSON file to ingest.
    file: PathBuf,
}

#[derive(clap::Args)]
pub(super) struct ListArgs {
    /// Maximum number of observations to list (1-1000).
    #[arg(long, default_value_t = DEFAULT_LIST_LIMIT, value_parser = |text: &str| crate::bounded(text, MAX_LIST_LIMIT))]
    limit: usize,

    /// Refuse to return results when any mapped file is stale.
    #[arg(long)]
    strict: bool,
}

impl TraceCommand {
    pub(super) fn run(
        self,
        repo: &Path,
        output: &mut Output<impl std::io::Write>,
    ) -> anyhow::Result<()> {
        match self {
            Self::Ingest(args) => args.run(repo, output),
            Self::List(args) => args.run(repo, output),
        }
    }
}

impl IngestArgs {
    fn run(self, repo: &Path, output: &mut Output<impl std::io::Write>) -> anyhow::Result<()> {
        let workspace = discover(repo)?;
        let mut store = open_published_store(&workspace)?;
        let (generation, files) = store
            .published_snapshot()?
            .ok_or_else(|| anyhow::anyhow!("index a workspace before ingesting traces"))?;
        let trace_bytes = read_trace(&self.file)?;
        let digest = *blake3::hash(&trace_bytes).as_bytes();
        let spans = otlp::parse(&trace_bytes).map_err(anyhow::Error::msg)?;
        let eligible = mapping::eligible_paths(&workspace)?;
        let requested = mapping::requested_paths(&workspace, &eligible, &spans);
        let paths = requested.iter().cloned().collect::<Vec<_>>();
        let symbols = store
            .generation_symbols_for_paths(generation.id, &paths)?
            .ok_or_else(|| anyhow::anyhow!("the pinned index generation is unavailable"))?;
        let files = files
            .into_iter()
            .filter(|file| requested.contains(&file.path))
            .collect::<Vec<_>>();
        let observations = mapping::map_spans(
            &workspace,
            &eligible,
            &symbols,
            &files,
            spans,
            Instant::now() + MAPPING_TIME_LIMIT,
        )?;
        let trace_source = self
            .file
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty() && name.len() <= 256)
            .unwrap_or("trace.json");
        let redactions = observations
            .iter()
            .map(|observation| observation.redactions)
            .fold(0_u32, u32::saturating_add);
        let ingestion =
            store.record_observations(generation.id, trace_source, &digest, &observations)?;
        output.traces_ingested(generation.id, trace_source, &digest, &ingestion, redactions)
    }
}

impl ListArgs {
    fn run(self, repo: &Path, output: &mut Output<impl std::io::Write>) -> anyhow::Result<()> {
        let observations = list_observations(repo, self.limit)?
            .ok_or_else(|| anyhow::anyhow!("no published index generation is available"))?;
        if self.strict && observations.observations.iter().any(|row| row.stale) {
            anyhow::bail!("strict trace listing refuses stale observations");
        }
        output.traces_listed(&observations)
    }
}

pub(super) fn observations_for_calls(
    repo: &Path,
    report: &CallReport,
) -> anyhow::Result<rhumbly_store::ObservationList> {
    if matches!(&report.results, CallResults::Refs(_) | CallResults::Path(_)) {
        return Ok(rhumbly_store::ObservationList {
            observations: Vec::new(),
            truncated: false,
        });
    }
    let mut paths = report
        .roots
        .iter()
        .map(|root| root.path.clone())
        .collect::<std::collections::BTreeSet<_>>();
    match &report.results {
        CallResults::Refs(sites) => paths.extend(sites.iter().map(|site| site.path.clone())),
        CallResults::Callers(groups) => {
            for group in groups {
                if let Some(caller) = &group.caller {
                    paths.insert(caller.path.clone());
                }
                for link in &group.links {
                    paths.insert(link.site.path.clone());
                    paths.insert(link.target.definition.path.clone());
                    for other in &link.other_targets {
                        paths.insert(other.definition.path.clone());
                    }
                }
            }
        }
        CallResults::Callees(calls) => {
            for call in calls {
                paths.insert(call.site.path.clone());
                paths.insert(call.definition.path.clone());
                paths.extend(
                    call.targets
                        .iter()
                        .map(|target| target.definition.path.clone()),
                );
            }
        }
        CallResults::Path(path) => {
            if let Some(path) = path {
                paths.insert(path.start.path.clone());
                paths.extend(path.steps.iter().map(|step| step.site.path.clone()));
            }
        }
    }
    observations_for_paths(repo, &paths)
}

pub(super) fn observations_for_impact(
    repo: &Path,
    report: &ImpactReport,
) -> anyhow::Result<rhumbly_store::ObservationList> {
    let mut paths = report
        .changed_files
        .iter()
        .map(|file| file.path.clone())
        .collect::<std::collections::BTreeSet<_>>();
    paths.extend(
        report
            .changed_symbols
            .iter()
            .map(|symbol| symbol.definition.path.clone()),
    );
    paths.extend(
        report
            .affected_contracts
            .iter()
            .map(|contract| contract.path.clone()),
    );
    paths.extend(
        report
            .dependents
            .iter()
            .map(|dependent| dependent.path.clone()),
    );
    paths.extend(report.type_usages.iter().map(|usage| usage.path.clone()));
    observations_for_paths(repo, &paths)
}

fn observations_for_paths(
    repo: &Path,
    paths: &std::collections::BTreeSet<RelativePath>,
) -> anyhow::Result<rhumbly_store::ObservationList> {
    let empty = || rhumbly_store::ObservationList {
        observations: Vec::new(),
        truncated: false,
    };
    if paths.is_empty() {
        return Ok(empty());
    }
    let Some(mut list) = list_observations(repo, MAX_LIST_LIMIT)? else {
        return Ok(empty());
    };
    list.observations.retain(|observation| {
        observation
            .file_path
            .as_ref()
            .is_some_and(|path| paths.contains(path))
    });
    Ok(list)
}

/// Lists observations from the workspace-bound index, or `None` when none is published.
fn list_observations(
    repo: &Path,
    limit: usize,
) -> anyhow::Result<Option<rhumbly_store::ObservationList>> {
    let state = read_workspace_store(repo, |_, store| store.list_observations(limit).map(Some))?;
    match state {
        PublishedState::Available {
            workspace,
            snapshot: mut observations,
        } => {
            mapping::refresh_stale(&workspace, &mut observations)?;
            Ok(Some(observations))
        }
        PublishedState::Unavailable(_) => Ok(None),
        PublishedState::RootMismatch { .. } => {
            anyhow::bail!("index belongs to another workspace")
        }
    }
}

fn read_trace(path: &Path) -> anyhow::Result<Vec<u8>> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(metadata.is_file(), "trace input must be a regular file");
    let size = metadata.len();
    anyhow::ensure!(
        size <= otlp::MAX_FILE_BYTES as u64,
        "trace file exceeds the 10 MiB limit"
    );
    let mut bytes = Vec::with_capacity(usize::try_from(size)?);
    file.take(otlp::MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() <= otlp::MAX_FILE_BYTES,
        "trace file exceeds the 10 MiB limit"
    );
    Ok(bytes)
}
