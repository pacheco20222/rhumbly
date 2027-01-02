use crate::{TimeoutArg, bounded, diagnostics::SnapshotNotes, output::Output, symbol::LanguageArg};
use rhumbly_search::{
    DEFAULT_BUDGET_BYTES, DEFAULT_LIMIT, MAX_BUDGET_BYTES, MAX_LIMIT,
    calls::{
        CallLimits, CallQuery, CallRequest, DEFAULT_CALLERS_BUDGET_BYTES, MAX_CALLERS_DEPTH,
        MAX_PATH_DEPTH, find_calls,
    },
};
use std::{io::Write, path::Path};

#[derive(clap::Args)]
pub(super) struct RefsArgs {
    /// Name to find in calls. For a type or value, other lines with the name are listed too.
    query: String,

    #[command(flatten)]
    options: CallOptions,

    /// Restrict to the exact dot-separated path qualifier.
    #[arg(long)]
    qualifier: Option<String>,

    /// Print one indented line with the source snippet for each call in compact output.
    #[arg(long)]
    snippet: bool,
}

impl RefsArgs {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let operation = CallQuery::Refs {
            qualifier: self.qualifier,
        };
        self.options
            .run(self.query, operation, self.snippet, repo, output)
    }
}

#[derive(clap::Args)]
pub(super) struct CallersArgs {
    /// Exact or qualified definition name whose candidate callers to find.
    query: String,

    #[command(flatten)]
    options: CallOptions,

    /// Maximum number of caller levels, between 1 and 10.
    #[arg(long, default_value_t = 1, value_parser = |text: &str| bounded(text, MAX_CALLERS_DEPTH))]
    depth: usize,

    /// Print one indented line with the source snippet for each call in compact output.
    #[arg(long)]
    snippet: bool,
}

impl CallersArgs {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let operation = CallQuery::Callers { depth: self.depth };
        self.options
            .run(self.query, operation, self.snippet, repo, output)
    }
}

#[derive(clap::Args)]
pub(super) struct CalleesArgs {
    /// Exact or qualified definition name whose direct calls to list.
    query: String,

    #[command(flatten)]
    options: CallOptions,

    /// Print one indented line with the source snippet for each call in compact output.
    #[arg(long)]
    snippet: bool,
}

impl CalleesArgs {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        self.options
            .run(self.query, CallQuery::Callees, self.snippet, repo, output)
    }
}

#[derive(clap::Args)]
pub(super) struct PathArgs {
    /// Exact or qualified starting definition name.
    from: String,

    /// Exact or qualified destination definition name.
    to: String,

    /// Maximum number of call edges in the path.
    #[arg(long, default_value_t = 5, value_parser = |text: &str| bounded(text, MAX_PATH_DEPTH))]
    max_depth: usize,

    #[command(flatten)]
    options: CallOptions,
}

impl PathArgs {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let operation = CallQuery::Path {
            to: self.to,
            max_depth: self.max_depth,
        };
        self.options.run(self.from, operation, false, repo, output)
    }
}

#[derive(clap::Args)]
struct CallOptions {
    /// Restrict to rust, csharp, php, typescript, javascript, python, or go.
    #[arg(long = "lang", value_enum)]
    language: Option<LanguageArg>,

    /// Match ASCII letters case-insensitively in definition queries.
    #[arg(long)]
    ignore_case: bool,

    /// Maximum number of results.
    #[arg(long, default_value_t = DEFAULT_LIMIT, value_parser = |text: &str| bounded(text, MAX_LIMIT))]
    limit: usize,

    /// Byte budget for results and roots (default: 32768 for callers, 16384 otherwise).
    #[arg(long, value_parser = |text: &str| bounded(text, MAX_BUDGET_BYTES))]
    budget: Option<usize>,

    /// Fail when extraction coverage is missing or an examined file is stale.
    #[arg(long)]
    strict: bool,

    /// Include every name-matched candidate instead of grouped summaries.
    #[arg(long)]
    all_candidates: bool,

    #[command(flatten)]
    timeout: TimeoutArg,
}

impl CallOptions {
    fn run(
        self,
        query: String,
        operation: CallQuery,
        snippet: bool,
        repo: &Path,
        output: &mut Output<impl Write>,
    ) -> anyhow::Result<()> {
        let default_budget = match operation {
            CallQuery::Callers { .. } => DEFAULT_CALLERS_BUDGET_BYTES,
            _ => DEFAULT_BUDGET_BYTES,
        };
        let request = CallRequest {
            query,
            operation,
            language: self.language.map(Into::into),
            ignore_case: self.ignore_case,
            limit: self.limit,
            budget_bytes: self.budget.unwrap_or(default_budget),
            format: output.budget_format(),
            all_candidates: self.all_candidates,
            snippet,
            strict: self.strict,
            timeout: self.timeout.get(),
            limits: CallLimits::default(),
        };
        let report = find_calls(repo, &request)?;
        let observed = crate::traces::observations_for_calls(repo, &report)?;
        if request.strict && observed.observations.iter().any(|row| row.stale) {
            anyhow::bail!("strict call query refuses stale runtime observations");
        }
        SnapshotNotes {
            skipped: &report.skipped,
            has_worktree_notice: report.worktree_notice.is_some(),
            coverage: &report.coverage,
            language: request.language,
            index_dir: &report.index_dir,
            timed_out: report.truncation_reasons.contains("query_timeout"),
        }
        .warn();
        output.calls(&request, &report, &observed, self.all_candidates)
    }
}
