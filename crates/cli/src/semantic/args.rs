use crate::{bounded, symbol::LanguageArg, timeout_seconds};
use clap::{Args, ValueEnum};
use rhumbly_adapters::lsp_live::{HierarchyDirection, LspDiagnosticSeverity};
use rhumbly_core::{RelativePath, Revision};
use rhumbly_daemon::{WireDiagnosticSeverity, WireHierarchyDirection, WireSemanticOperation};
use serde::Serialize;

pub(crate) const MAX_RESULTS: usize = 1024;
const DEFAULT_LSP_TIMEOUT_SECONDS: u64 = 30;

#[derive(Args)]
pub(crate) struct LiveArgs {
    /// Repository-relative source file.
    #[arg(long, value_name = "REL_PATH", value_parser = crate::path_arg::relative_path)]
    pub(super) path: Option<RelativePath>,
    /// Language preset when `--path` is omitted for workspace-level queries.
    #[arg(long, value_enum)]
    pub(super) language: Option<LanguageArg>,
    /// Explicitly allow running a language server with local project access.
    #[arg(long, required = true)]
    pub(super) trust_lsp: bool,
    /// Allow read-only grounding of regular files outside the workspace root.
    #[arg(long)]
    pub(super) allow_external_targets: bool,
    /// Language server executable override (path or binary on PATH).
    #[arg(long)]
    pub(super) server: Option<String>,
    /// Server argument. Repeat for each argument (e.g. --server-arg=--stdio).
    #[arg(long = "server-arg", requires = "server", allow_hyphen_values = true)]
    pub(super) server_args: Vec<String>,
    /// Deadline per language server exchange, in seconds.
    #[arg(long, default_value_t = DEFAULT_LSP_TIMEOUT_SECONDS, value_parser = timeout_seconds)]
    pub(super) timeout: u64,
    /// Maximum returned results, including nested symbols.
    #[arg(long, default_value = "50", value_parser = |text: &str| bounded(text, MAX_RESULTS))]
    pub(super) limit: usize,
}

#[derive(Args)]
pub(crate) struct SemanticArgs {
    /// Live language server operation.
    #[arg(value_enum)]
    pub(super) operation: Operation,
    /// Repository-relative source file for an edit preview.
    #[arg(
        value_name = "REL_PATH",
        conflicts_with = "path",
        value_parser = crate::path_arg::relative_path
    )]
    pub(super) preview_path: Option<RelativePath>,
    /// Proposed rename replacement.
    #[arg(long, value_name = "NAME")]
    pub(super) new_name: Option<String>,
    /// Exclusive UTF-8 end offset for a code action range.
    #[arg(long = "end-offset", alias = "end-byte-offset")]
    pub(super) end_byte_offset: Option<usize>,
    /// Canonical UTF-8 byte offset (zero-based).
    #[arg(long, alias = "offset", conflicts_with_all = ["line", "col"])]
    pub(super) byte_offset: Option<usize>,
    /// Source line, starting at 1.
    #[arg(long, requires = "col")]
    pub(super) line: Option<usize>,
    /// Unicode character column, starting at 1.
    #[arg(long, alias = "column", requires = "line")]
    pub(super) col: Option<usize>,
    /// Include the declaration in references.
    #[arg(long)]
    pub(super) include_declaration: bool,
    /// Direction for call-hierarchy or type-hierarchy queries.
    #[arg(long, value_enum)]
    pub(super) direction: Option<DirectionArg>,
    /// Symbol query string for workspace-symbols.
    #[arg(long)]
    pub(super) query: Option<String>,
    /// Resolve target position from a symbol name in the published index.
    #[arg(long, value_name = "NAME", conflicts_with_all = ["byte_offset", "line", "col"])]
    pub(super) symbol: Option<String>,
    #[command(flatten)]
    pub(super) live: LiveArgs,
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Operation {
    Definition,
    References,
    Implementation,
    TypeDefinition,
    Hover,
    Symbols,
    CallHierarchy,
    TypeHierarchy,
    WorkspaceSymbols,
    Rename,
    CodeActions,
    QuickFix,
    OrganizeImports,
    Format,
}

impl From<Operation> for WireSemanticOperation {
    fn from(value: Operation) -> Self {
        match value {
            Operation::Definition => Self::Definition,
            Operation::References => Self::References,
            Operation::Implementation => Self::Implementation,
            Operation::TypeDefinition => Self::TypeDefinition,
            Operation::Hover => Self::Hover,
            Operation::Symbols => Self::Symbols,
            Operation::CallHierarchy => Self::CallHierarchy,
            Operation::TypeHierarchy => Self::TypeHierarchy,
            Operation::WorkspaceSymbols => Self::WorkspaceSymbols,
            Operation::Rename => Self::Rename,
            Operation::CodeActions => Self::CodeActions,
            Operation::QuickFix => Self::QuickFix,
            Operation::OrganizeImports => Self::OrganizeImports,
            Operation::Format => Self::Format,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, ValueEnum)]
pub(super) enum DirectionArg {
    Incoming,
    Outgoing,
    Supertypes,
    Subtypes,
    Both,
}

impl From<DirectionArg> for HierarchyDirection {
    fn from(value: DirectionArg) -> Self {
        match value {
            DirectionArg::Incoming => Self::Incoming,
            DirectionArg::Outgoing => Self::Outgoing,
            DirectionArg::Supertypes => Self::Supertypes,
            DirectionArg::Subtypes => Self::Subtypes,
            DirectionArg::Both => Self::Both,
        }
    }
}

impl From<DirectionArg> for WireHierarchyDirection {
    fn from(value: DirectionArg) -> Self {
        match value {
            DirectionArg::Incoming => Self::Incoming,
            DirectionArg::Outgoing => Self::Outgoing,
            DirectionArg::Supertypes => Self::Supertypes,
            DirectionArg::Subtypes => Self::Subtypes,
            DirectionArg::Both => Self::Both,
        }
    }
}

#[derive(Args)]
pub(crate) struct DiagnosticsArgs {
    /// Return only diagnostics with this severity.
    #[arg(long, value_enum)]
    pub(super) severity: Option<Severity>,
    /// Sweep workspace diagnostics (or pull one server with --language and no --budget).
    #[arg(long)]
    pub(super) workspace: bool,
    /// Sweep only files that differ from HEAD (or --base): staged, unstaged and untracked.
    #[arg(long, conflicts_with_all = ["path", "workspace"])]
    pub(super) changed: bool,
    /// Base Git commit-ish for --changed (defaults to HEAD).
    #[arg(long, requires = "changed", conflicts_with_all = ["workspace", "path"], allow_hyphen_values = true)]
    pub(super) base: Option<String>,
    /// Hard stdout byte budget for a sweep (default 65536).
    #[arg(long, value_parser = |text: &str| bounded(text, 1_048_576))]
    pub(super) budget: Option<usize>,
    /// Also print the findings marked likely false in compact output. JSON always keeps them.
    #[arg(long)]
    pub(super) all: bool,
    #[command(flatten)]
    pub(super) live: LiveArgs,
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

impl From<Severity> for LspDiagnosticSeverity {
    fn from(value: Severity) -> Self {
        match value {
            Severity::Error => Self::Error,
            Severity::Warning => Self::Warning,
            Severity::Info => Self::Info,
            Severity::Hint => Self::Hint,
        }
    }
}

impl From<Severity> for WireDiagnosticSeverity {
    fn from(value: Severity) -> Self {
        match value {
            Severity::Error => Self::Error,
            Severity::Warning => Self::Warning,
            Severity::Info => Self::Info,
            Severity::Hint => Self::Hint,
        }
    }
}

#[derive(Serialize)]
pub(super) struct Report<'a, T> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) path: Option<&'a RelativePath>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) language: Option<&'static str>,
    pub(super) revision: Option<&'a Revision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) operation: Option<Operation>,
    #[serde(flatten)]
    pub(super) result: T,
}

#[cfg(test)]
mod tests {
    use crate::Cli;
    use clap::CommandFactory;

    #[test]
    fn live_commands_default_to_thirty_seconds_and_accept_an_override() -> Result<(), clap::Error> {
        for command in [
            vec!["rhumbly", "diagnostics", "--path", "main.rs"],
            vec!["rhumbly", "semantic", "organize-imports", "main.rs"],
        ] {
            let command = command.into_iter().chain(["--trust-lsp"]);
            let default = Cli::command().try_get_matches_from(command.clone())?;
            assert_eq!(
                default
                    .subcommand()
                    .and_then(|(_, args)| args.get_one::<u64>("timeout")),
                Some(&30)
            );
            let override_timeout =
                Cli::command().try_get_matches_from(command.chain(["--timeout", "3"]))?;
            assert_eq!(
                override_timeout
                    .subcommand()
                    .and_then(|(_, args)| args.get_one::<u64>("timeout")),
                Some(&3)
            );
        }
        Ok(())
    }
}
