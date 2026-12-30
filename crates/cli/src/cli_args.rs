use clap::{Args, ValueEnum};
use rhumbly_search::{
    DEFAULT_BUDGET_BYTES, DEFAULT_LIMIT, DEFAULT_TIMEOUT, MAX_BUDGET_BYTES, MAX_LIMIT,
    MAX_TIMEOUT_SECS, SearchMode,
};
use std::time::Duration;

/// Shown below the command list by `rhumbly help`.
pub(crate) const EXAMPLES: &str = "Examples:
  rhumbly init                              create the index for this repository
  rhumbly index                             index the current files
  rhumbly symbol TokenStore.refresh         find a definition
  rhumbly callers TokenStore.refresh        find who calls it
  rhumbly search \"refresh token\"            search paths and contents
  rhumbly impact --base HEAD                see what your changes affect
  rhumbly context \"Fix refresh races\"       gather source for a task
  rhumbly update                            install the latest version (uses the network)

Run `rhumbly help <COMMAND>` for the options of a command.";

#[derive(Args)]
pub(crate) struct SearchArgs {
    /// Text, regex, path fragment or Tree-sitter S-expression to find.
    pub(crate) pattern: String,

    /// How to interpret the pattern. Auto lists path hits, then literal content hits.
    /// Regex matches never span lines. AST queries require a language and named captures.
    #[arg(long, value_enum, default_value = "auto")]
    pub(crate) mode: ModeArg,

    /// Grammar to use for AST search.
    #[arg(long, value_enum)]
    pub(crate) language: Option<crate::symbol::LanguageArg>,

    /// Restrict results to a repository-relative file, directory or glob in any search mode.
    #[arg(long, value_parser = crate::path_arg::portable_path)]
    pub(crate) path: Option<String>,

    /// Match case-insensitively.
    #[arg(long)]
    pub(crate) ignore_case: bool,

    /// Maximum number of results.
    #[arg(long, default_value_t = DEFAULT_LIMIT, value_parser = |text: &str| crate::bounded(text, MAX_LIMIT))]
    pub(crate) limit: usize,

    /// Byte budget for the results array. The envelope and echoed query (up to 4096 bytes) are outside it.
    #[arg(long, default_value_t = DEFAULT_BUDGET_BYTES, value_parser = |text: &str| crate::bounded(text, MAX_BUDGET_BYTES))]
    pub(crate) budget: usize,

    /// Fail instead of returning partial results when an indexed file changed.
    #[arg(long)]
    pub(crate) strict: bool,

    #[command(flatten)]
    pub(crate) timeout: TimeoutArg,
}

/// Wall-clock limit shared by every read command.
#[derive(Args)]
pub(crate) struct TimeoutArg {
    /// Stop after this many seconds and report the results gathered so far.
    #[arg(
        long = "timeout",
        value_name = "SECONDS",
        default_value_t = DEFAULT_TIMEOUT.as_secs(),
        value_parser = timeout_seconds
    )]
    seconds: u64,
}

impl TimeoutArg {
    pub(crate) fn get(&self) -> Duration {
        Duration::from_secs(self.seconds)
    }
}

pub(crate) fn timeout_seconds(text: &str) -> Result<u64, String> {
    match text.parse::<u64>() {
        Ok(value) if (1..=MAX_TIMEOUT_SECS).contains(&value) => Ok(value),
        _ => Err(format!("expected an integer from 1 to {MAX_TIMEOUT_SECS}")),
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum ModeArg {
    Auto,
    Literal,
    Regex,
    Path,
    Ast,
}

impl From<ModeArg> for SearchMode {
    fn from(mode: ModeArg) -> Self {
        match mode {
            ModeArg::Auto => Self::Auto,
            ModeArg::Literal => Self::Literal,
            ModeArg::Regex => Self::Regex,
            ModeArg::Path => Self::Path,
            ModeArg::Ast => Self::Ast,
        }
    }
}
