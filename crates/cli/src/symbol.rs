use crate::{
    TimeoutArg, bounded,
    diagnostics::{self, SnapshotNotes},
    output::Output,
};
use clap::ValueEnum;
use rhumbly_core::{Language, RelativePath, SymbolKind};
use rhumbly_search::{
    DEFAULT_BUDGET_BYTES, DEFAULT_LIMIT, MAX_BUDGET_BYTES, MAX_LIMIT, TruncationReason,
    symbols::{
        SymbolReport, SymbolRequest, find_symbols, find_symbols_with_snippets,
        find_symbols_with_source, outline,
    },
};
use std::{io::Write, path::Path};

#[derive(clap::Args)]
pub(super) struct SymbolArgs {
    /// Exact name or name qualified with dots, double colons, or backslashes.
    query: String,

    /// Definition kind. Repeat to allow more than one kind.
    #[arg(long = "kind", value_enum, value_name = "KIND")]
    kinds: Vec<KindArg>,

    /// Restrict to rust, csharp, php, typescript, javascript, python, or go.
    #[arg(long = "lang", value_enum)]
    language: Option<LanguageArg>,

    /// Include bounded source text for each definition.
    #[arg(long)]
    snippet: bool,

    /// Include the source of each definition with line numbers, as far as the budget allows.
    /// Attributes and comments above a definition are not part of it in every language.
    #[arg(long, conflicts_with = "snippet")]
    source: bool,

    /// Match ASCII letters case-insensitively.
    #[arg(long)]
    ignore_case: bool,

    /// Maximum number of results.
    #[arg(long, default_value_t = DEFAULT_LIMIT, value_parser = |text: &str| bounded(text, MAX_LIMIT))]
    limit: usize,

    /// Byte budget for the results array. The envelope and echoed query (up to 4096 bytes) are outside it.
    #[arg(long, default_value_t = DEFAULT_BUDGET_BYTES, value_parser = |text: &str| bounded(text, MAX_BUDGET_BYTES))]
    budget: usize,

    /// Fail when extraction coverage is missing or an examined file is stale.
    #[arg(long)]
    strict: bool,

    #[command(flatten)]
    timeout: TimeoutArg,
}

pub(super) fn run(
    repo: &Path,
    args: SymbolArgs,
    output: &mut Output<impl Write>,
) -> anyhow::Result<()> {
    let request = SymbolRequest {
        query: args.query,
        kinds: args.kinds.into_iter().map(Into::into).collect(),
        language: args.language.map(Into::into),
        ignore_case: args.ignore_case,
        limit: args.limit,
        budget_bytes: args.budget,
        format: output.budget_format(),
        strict: args.strict,
        timeout: args.timeout.get(),
    };
    let report = if args.snippet {
        find_symbols_with_snippets(repo, &request)?
    } else if args.source {
        find_symbols_with_source(repo, &request)?
    } else {
        find_symbols(repo, &request)?
    };
    warn(&request, &report);
    output.symbols(&request, &report)
}

#[derive(clap::Args)]
pub(super) struct OutlineArgs {
    /// Indexed repository-relative source path.
    #[arg(value_parser = crate::path_arg::relative_path)]
    path: RelativePath,

    /// Maximum number of results.
    #[arg(long, default_value_t = DEFAULT_LIMIT, value_parser = |text: &str| bounded(text, MAX_LIMIT))]
    limit: usize,

    /// Byte budget for the results array.
    #[arg(long, default_value_t = DEFAULT_BUDGET_BYTES, value_parser = |text: &str| bounded(text, MAX_BUDGET_BYTES))]
    budget: usize,

    #[command(flatten)]
    timeout: TimeoutArg,
}

pub(super) fn run_outline(
    repo: &Path,
    args: OutlineArgs,
    output: &mut Output<impl Write>,
) -> anyhow::Result<()> {
    let report = outline(
        repo,
        &args.path,
        args.limit,
        (output.budget_format(), args.budget),
        args.timeout.get(),
    )?;
    output.outline(&args.path, (args.limit, args.budget), &report)
}

fn warn(request: &SymbolRequest, report: &SymbolReport) {
    SnapshotNotes {
        skipped: &report.skipped,
        has_worktree_notice: report.worktree_notice.is_some(),
        coverage: &report.coverage,
        language: request.language,
        index_dir: &report.index_dir,
        timed_out: report.truncation.reason == Some(TruncationReason::QueryTimeout),
    }
    .warn();
    if let (true, Some(cost)) = (report.results.is_empty(), report.first_result_cost) {
        diagnostics::say(format!(
            "hint: budget of {} bytes admits no result; the first needs at least {cost} bytes",
            request.budget_bytes
        ));
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum LanguageArg {
    Rust,
    #[value(name = "csharp")]
    CSharp,
    Php,
    #[value(name = "typescript", alias = "ts")]
    TypeScript,
    #[value(name = "javascript", alias = "js")]
    JavaScript,
    #[value(alias = "py")]
    Python,
    Go,
}

impl From<LanguageArg> for Language {
    fn from(value: LanguageArg) -> Self {
        match value {
            LanguageArg::Rust => Self::Rust,
            LanguageArg::CSharp => Self::CSharp,
            LanguageArg::Php => Self::Php,
            LanguageArg::TypeScript => Self::TypeScript,
            LanguageArg::JavaScript => Self::JavaScript,
            LanguageArg::Python => Self::Python,
            LanguageArg::Go => Self::Go,
        }
    }
}

macro_rules! kind_values {
    ($($kind:ident = $label:literal),+ $(,)?) => {
        #[derive(Clone, Copy, ValueEnum)]
        enum KindArg {
            $(#[value(name = $label)] $kind),+
        }

        impl From<KindArg> for SymbolKind {
            fn from(value: KindArg) -> Self {
                match value {
                    $(KindArg::$kind => Self::$kind),+
                }
            }
        }
    };
}

kind_values!(
    Module = "module",
    Namespace = "namespace",
    Class = "class",
    Struct = "struct",
    Record = "record",
    Interface = "interface",
    Trait = "trait",
    Enum = "enum",
    Union = "union",
    Impl = "impl",
    Function = "function",
    Method = "method",
    Constructor = "constructor",
    Property = "property",
    Field = "field",
    Constant = "constant",
    Static = "static",
    TypeAlias = "type_alias",
    Macro = "macro",
    Delegate = "delegate",
    Event = "event",
);
