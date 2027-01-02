use crate::{TimeoutArg, bounded, diagnostics, output::Output, symbol::LanguageArg};
use rhumbly_context::{
    ContextReport, ContextRequest, DEFAULT_BUDGET_BYTES, DEFAULT_EXPAND_BUDGET_BYTES,
    DEFAULT_LIMIT, ExpandRequest, MAX_BUDGET_BYTES, MAX_LIMIT, Tokenizer, compile, expand,
};
use std::{io::Write, path::Path};

#[derive(clap::Args)]
pub(super) struct ContextArgs {
    /// Task description, at most 4096 bytes. Name symbols, paths or quoted strings.
    task: String,

    /// Budget in bytes or tokens for the complete result.
    #[arg(long, default_value_t = DEFAULT_BUDGET_BYTES, value_parser = |text: &str| bounded(text, MAX_BUDGET_BYTES))]
    budget: usize,

    /// Budget tokenizer: bytes (default) or rhumbly-code-v1.
    #[arg(long, value_name = "bytes|rhumbly-code-v1")]
    tokenizer: Option<Tokenizer>,

    /// Maximum number of items.
    #[arg(long, default_value_t = DEFAULT_LIMIT, value_parser = |text: &str| bounded(text, MAX_LIMIT))]
    limit: usize,

    /// Restrict symbol, relationship and match candidates to rust, csharp, php, typescript, javascript, python, or go.
    #[arg(long = "lang", value_enum)]
    language: Option<LanguageArg>,

    /// Fail instead of returning a partial snapshot when files changed or coverage is missing.
    #[arg(long)]
    strict: bool,

    #[command(flatten)]
    timeout: TimeoutArg,
}

impl ContextArgs {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let request = ContextRequest {
            task: self.task,
            budget_bytes: retrieval_budget(self.tokenizer, self.budget),
            limit: self.limit,
            language: self.language.map(Into::into),
            strict: self.strict,
            timeout: self.timeout.get(),
        };
        let report = compile(repo, &request)?;
        let token_budget = token_budget(self.tokenizer, self.budget);
        warn(&request, &report, token_budget.is_none());
        output.context(&request, &report, token_budget)
    }
}

fn warn(request: &ContextRequest, report: &ContextReport, byte_budget: bool) {
    let skipped = &report.skipped;
    if report.worktree_notice.is_none() && skipped.stale_files > 0 {
        diagnostics::say(format!(
            "warning: {} indexed files changed since indexing and were excluded from results; run `rhumbly index`",
            skipped.stale_files
        ));
    }
    if skipped.invalid_index_entries > 0 {
        diagnostics::say(format!(
            "warning: skipped {} invalid index entries; delete {} and run `rhumbly index`",
            skipped.invalid_index_entries,
            crate::output::escaped_path(&report.index_dir)
        ));
    }
    if report.partial_reasons.contains(&"generation_changed") {
        diagnostics::say("warning: the published generation changed during compilation; later stages were dropped. Rerun `rhumbly context`".to_owned());
    }
    if report.coverage.missing_extractions > 0 {
        diagnostics::say(format!(
            "warning: missing extractions for {} indexed files; run `rhumbly index`",
            report.coverage.missing_extractions
        ));
    }
    if report.partial_reasons.contains(&"query_timeout") {
        diagnostics::warn_timeout();
    }
    if byte_budget && report.items.is_empty() && report.truncation.omitted_units > 0 {
        diagnostics::say(format!(
            "hint: budget of {} bytes admits no item; raise --budget or expand a handle listed in omissions",
            request.budget_bytes
        ));
    }
}

#[derive(clap::Args)]
pub(super) struct ExpandArgs {
    /// Handle from `rhumbly context`.
    handle: String,

    /// Budget in bytes for text, or in tokens for the complete result.
    #[arg(long, default_value_t = DEFAULT_EXPAND_BUDGET_BYTES, value_parser = |text: &str| bounded(text, MAX_BUDGET_BYTES))]
    budget: usize,

    /// Budget tokenizer: bytes (default) or rhumbly-code-v1.
    #[arg(long, value_name = "bytes|rhumbly-code-v1")]
    tokenizer: Option<Tokenizer>,
}

impl ExpandArgs {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let request = ExpandRequest {
            handle: self.handle,
            budget_bytes: retrieval_budget(self.tokenizer, self.budget),
        };
        let report = expand(repo, &request)?;
        output.expand(
            request.budget_bytes,
            &report,
            token_budget(self.tokenizer, self.budget),
        )
    }
}

fn token_budget(tokenizer: Option<Tokenizer>, budget: usize) -> Option<usize> {
    (tokenizer == Some(Tokenizer::RhumblyCodeV1)).then_some(budget)
}

fn retrieval_budget(tokenizer: Option<Tokenizer>, budget: usize) -> usize {
    if token_budget(tokenizer, budget).is_some() {
        MAX_BUDGET_BYTES
    } else {
        budget
    }
}
