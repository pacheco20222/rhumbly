#![forbid(unsafe_code)]

mod app;
mod architecture;
mod ast;
mod calls;
mod cli_args;
mod context;
mod daemon;
mod daemon_route;
mod deps;
mod diagnostics;
mod diff;
mod eval;
mod export;
mod graph;
mod impact;
mod implementations;
mod import;
mod index;
mod knowledge;
mod mcp;
mod operations;
mod output;
mod path_arg;
mod query;
mod registry;
mod semantic;
mod symbol;
mod tests_cmd;
mod traces;
mod ui;
mod update;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use cli_args::{EXAMPLES, SearchArgs};
pub(crate) use cli_args::{TimeoutArg, timeout_seconds};
use output::{Output, OutputFormat};
pub(crate) use rhumbly_search::{
    DEFAULT_LIMIT, DEFAULT_TIMEOUT, MAX_BUDGET_BYTES, MAX_LIMIT, MAX_TIMEOUT_SECS,
};
use rhumbly_search::{SearchRequest, TruncationReason};
use std::{
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Parser)]
#[command(about = "Maintain the local Rhumbly workspace index", version, after_help = EXAMPLES)]
struct Cli {
    /// Directory from which Rhumbly discovers the workspace.
    #[arg(long, global = true, default_value = ".")]
    repo: PathBuf,

    /// Output format. compact is for reading (source text lines are prefixed with `  | `); json
    /// and jsonl are for machines.
    #[arg(long, global = true, value_enum)]
    format: Option<OutputFormat>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Initialize the workspace index.
    Init,
    /// Publish a new index generation.
    Index(index::IndexArgs),
    /// Check the latest indexed generation against the workspace.
    Status(operations::StatusArgs),
    /// Inspect Git and build topology without opening the workspace index.
    Workspace,
    /// Discover declared and conventional build, test, and run targets.
    Targets,
    /// Inspect index health without writing to the database.
    Doctor,
    /// Prune inactive index generations.
    Gc(operations::GcArgs),
    /// Publish generations as the worktree changes. Holds the index writer lock until stopped.
    Watch {
        /// Milliseconds to collapse watcher events into one reconcile. At most 60000.
        #[arg(long, default_value_t = 200)]
        debounce: u64,
        /// Seconds between metadata reconciles that catch missed watcher events. From 1 to 60.
        #[arg(long, default_value_t = 2)]
        reconcile: u64,
    },
    /// Search the published generation by content or path, with an optional path filter in any mode.
    Search(SearchArgs),
    /// Find source-grounded framework and infrastructure declarations.
    App(app::AppArgs),
    /// Find structured project knowledge and candidate citations in the published generation.
    Knowledge(knowledge::KnowledgeArgs),
    /// Inspect indexed package dependencies and service contracts.
    Deps(deps::DepsArgs),
    /// Find explicit definitions in the published generation.
    Symbol(symbol::SymbolArgs),
    /// List indexed syntactic definitions in one source file.
    Outline(symbol::OutlineArgs),
    /// Inspect a bounded Tree-sitter syntax tree.
    Ast(ast::AstArgs),
    /// Find explicit call sites by callee spelling.
    Refs(calls::RefsArgs),
    /// Find candidate callers by name and walk outward up to ten levels.
    Callers(calls::CallersArgs),
    /// Find direct call sites and candidate targets for each definition.
    Callees(calls::CalleesArgs),
    /// Find source-grounded candidate implementations and overrides.
    Implementations(implementations::ImplementationArgs),
    /// Query a trusted language server for live semantic navigation.
    Semantic(semantic::SemanticArgs),
    /// Retrieve compiler and language server diagnostics for a source file.
    Diagnostics(semantic::DiagnosticsArgs),
    /// Find a shortest directed path over call edges.
    Path(calls::PathArgs),
    /// Run a read-only Cypher query over the published generation.
    Query(query::QueryArgs),
    /// Report changed definitions, affected contracts, possible callers, and test scope.
    Impact(impact::ImpactArgs),
    /// Compare two retained index generations.
    Diff(diff::DiffArgs),
    /// Discover suggested modules, dependencies, cycles, and entrypoints.
    Architecture(architecture::ArchitectureArgs),
    /// List potentially affected tests and recommended test scope for the working tree.
    Tests(tests_cmd::TestsArgs),
    /// Compile ranked, source-grounded context for a task within a byte budget.
    Context(context::ContextArgs),
    /// Return the verified bytes behind a handle from `rhumbly context`.
    Expand(context::ExpandArgs),
    /// Export the published snapshot as JSONL (default) or JSON.
    Export(export::ExportArgs),
    /// Explore relationships in the published graph.
    Graph(graph::GraphArgs),
    /// Start, inspect, or stop the optional local daemon.
    #[command(subcommand)]
    Daemon(daemon::DaemonCommand),
    /// Start the authenticated loopback graph explorer.
    Ui(ui::UiArgs),
    /// Serve Rhumbly tools over the Model Context Protocol on stdio.
    Mcp(mcp::Options),
    /// Run or validate development evaluation data.
    #[command(subcommand)]
    Eval(eval::EvalCommand),
    /// Manage explicit multi-repository registrations.
    Registry(registry::RegistryArgs),
    /// Ingest or list observed runtime trace evidence.
    #[command(subcommand)]
    Traces(traces::TraceCommand),
    /// Validate a versioned JSONL snapshot file for a repository scope.
    Import(import::ImportArgs),
    /// Install the latest main from GitHub with cargo (uses the network).
    Update,
}

fn bounded(text: &str, max: usize) -> Result<usize, String> {
    match text.parse::<usize>() {
        Ok(value) if (1..=max).contains(&value) => Ok(value),
        _ => Err(format!("expected an integer from 1 to {max}")),
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().collect();
    let command = if eval::uses_corpus_options(&args) {
        Cli::command()
            .mut_arg("repo", |argument| argument.global(false))
            .mut_subcommand("eval", eval::configure)
    } else {
        Cli::command()
    };
    let mut matches = command.get_matches_from(args);
    let cli = Cli::from_arg_matches_mut(&mut matches).unwrap_or_else(|error| error.exit());
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {}", output::escaped(&format!("{error:#}")));
            if matches!(
                error.downcast_ref::<rhumbly_eval::EvalError>(),
                Some(rhumbly_eval::EvalError::HoldoutUnavailable)
            ) {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    if let Command::Mcp(options) = cli.command {
        let compact = matches!(cli.format, Some(OutputFormat::Compact));
        return mcp::serve_stdio(cli.repo, options.with_compact(compact));
    }
    let stdout = std::io::stdout();
    let default_format = if matches!(cli.command, Command::Export(_)) {
        OutputFormat::Jsonl
    } else {
        OutputFormat::Compact
    };
    let mut output = Output::new(stdout.lock(), cli.format.unwrap_or(default_format));
    execute(cli, &mut output, None)
}

/// Runs a parsed command against any output sink. Shared by the CLI and the MCP transport.
fn execute(
    cli: Cli,
    output: &mut Output<impl std::io::Write>,
    mcp: Option<&mcp::Session>,
) -> anyhow::Result<()> {
    match cli.command {
        Command::Mcp(_) => anyhow::bail!("mcp cannot run inside another command"),
        Command::Init => output.init(&rhumbly_index::init(&cli.repo)?)?,
        Command::Index(args) => args.run(
            &cli.repo,
            output,
            mcp.is_some_and(mcp::Session::trust_semantic_index),
        )?,
        Command::Status(args) => args.run(&cli.repo, output)?,
        Command::Targets => output.targets(&rhumbly_workspace::discover_targets(&cli.repo)?)?,
        Command::Workspace => {
            output.workspace(&rhumbly_workspace::discover_topology(&cli.repo)?)?
        }
        Command::Doctor => operations::doctor(&cli.repo, output)?,
        Command::Gc(args) => args.run(&cli.repo, output)?,
        Command::Watch {
            debounce,
            reconcile,
        } => run_watch(&cli.repo, debounce, reconcile, output)?,
        Command::App(args) => args.run(&cli.repo, output)?,
        Command::Knowledge(args) => args.run(&cli.repo, output)?,
        Command::Symbol(args) => symbol::run(&cli.repo, args, output)?,
        Command::Outline(args) => symbol::run_outline(&cli.repo, args, output)?,
        Command::Ast(args) => args.run(&cli.repo, output)?,
        Command::Refs(args) => args.run(&cli.repo, output)?,
        Command::Callers(args) => args.run(&cli.repo, output)?,
        Command::Callees(args) => args.run(&cli.repo, output)?,
        Command::Implementations(args) => args.run(&cli.repo, output)?,
        Command::Semantic(args) => args.run(&cli.repo, output, mcp)?,
        Command::Diagnostics(args) => args.run(&cli.repo, output, mcp)?,
        Command::Path(args) => args.run(&cli.repo, output)?,
        Command::Query(args) => args.run(&cli.repo, output)?,
        Command::Graph(args) => args.run(&cli.repo, output)?,
        Command::Daemon(command) => command.run(&cli.repo, output)?,
        Command::Ui(args) => args.run(&cli.repo)?,
        Command::Architecture(args) => args.run(&cli.repo, output)?,
        Command::Impact(args) => args.run(&cli.repo, output)?,
        Command::Diff(args) => args.run(&cli.repo, output)?,
        Command::Tests(args) => args.run(&cli.repo, output)?,
        Command::Context(args) => args.run(&cli.repo, output)?,
        Command::Expand(args) => args.run(&cli.repo, output)?,
        Command::Export(args) => args.run(&cli.repo, output)?,
        Command::Eval(command) => command.run(&cli.repo, output)?,
        Command::Deps(args) => args.run(&cli.repo, output)?,
        Command::Registry(args) => args.run(output)?,
        Command::Traces(args) => args.run(&cli.repo, output)?,
        Command::Import(args) => args.run(output)?,
        Command::Search(args) => run_search(&cli.repo, args, output)?,
        Command::Update => update::run(output)?,
    }
    Ok(())
}

fn run_watch(
    repo: &std::path::Path,
    debounce: u64,
    reconcile: u64,
    output: &mut Output<impl std::io::Write>,
) -> anyhow::Result<()> {
    let options = rhumbly_index::WatchOptions::new(
        Duration::from_millis(debounce),
        Duration::from_secs(reconcile),
    )?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
    let mut write_error = None;
    let write_stop = Arc::clone(&stop);
    rhumbly_index::watch(
        repo,
        &options,
        &stop,
        |event| {
            if let Err(error) = output.watch(&event) {
                write_error = Some(error);
                write_stop.store(true, Ordering::Relaxed);
            }
        },
        |warning| eprintln!("warning: {}", output::escaped(warning)),
    )?;
    if let Some(error) = write_error {
        return Err(error);
    }
    Ok(())
}

fn run_search(
    repo: &std::path::Path,
    args: SearchArgs,
    output: &mut Output<impl std::io::Write>,
) -> anyhow::Result<()> {
    let request = SearchRequest {
        pattern: args.pattern,
        mode: args.mode.into(),
        language: args.language.map(Into::into),
        path: args.path,
        ignore_case: args.ignore_case,
        limit: args.limit,
        budget_bytes: args.budget,
        format: output.budget_format(),
        strict: args.strict,
        timeout: args.timeout.get(),
    };
    let report = rhumbly_search::search(repo, &request)?;
    if report.truncation.reason == Some(TruncationReason::QueryTimeout) {
        diagnostics::warn_timeout();
    }
    if report.worktree_notice.is_none() && report.skipped.stale_files > 0 {
        diagnostics::say(format!(
            "warning: {} indexed files changed since indexing and were excluded from results; run `rhumbly index`",
            report.skipped.stale_files
        ));
    }
    if let (true, Some(cost)) = (report.hits.is_empty(), report.first_result_cost) {
        diagnostics::say(format!(
            "hint: budget of {} bytes admits no result; the first needs at least {cost} bytes",
            request.budget_bytes
        ));
    }
    output.search(&request, &report)
}
