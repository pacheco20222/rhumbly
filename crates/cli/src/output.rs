use clap::ValueEnum;
use notice::Notices;
use rhumbly_core::{Language, Revision, needs_terminal_escape};
use rhumbly_index::{InitReport, WorkspaceKind};
use rhumbly_search::{BudgetFormat, symbols::LanguageCoverage};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::Write,
    path::Path,
};

mod affected;
mod app;
mod architecture;
mod calls;
mod context;
mod deps;
mod diff;
mod export;
mod impact;
mod implementations;
mod import;
mod index;
mod notice;
mod operations;
mod query;
mod registry;
mod search;
mod status;
mod status_coverage;
mod symbols;
mod targets;
mod traces;
mod watch;
mod workspace;

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum OutputFormat {
    Compact,
    Json,
    Jsonl,
}

pub(super) struct Output<W> {
    writer: W,
    format: OutputFormat,
    compact_json: bool,
}

impl<W: Write> Output<W> {
    pub(super) fn new(writer: W, format: OutputFormat) -> Self {
        Self {
            writer,
            format,
            compact_json: false,
        }
    }

    pub(super) fn new_compact_json(writer: W) -> Self {
        Self {
            writer,
            format: OutputFormat::Json,
            compact_json: true,
        }
    }

    pub(super) fn format(&self) -> OutputFormat {
        self.format
    }

    pub(super) fn empty_like(&self) -> Output<Vec<u8>> {
        Output {
            writer: Vec::new(),
            format: self.format,
            compact_json: self.compact_json,
        }
    }

    /// Format a byte budget must be charged for.
    pub(super) fn budget_format(&self) -> BudgetFormat {
        match self.format {
            OutputFormat::Compact => BudgetFormat::Compact,
            OutputFormat::Json if !self.compact_json => BudgetFormat::Json,
            OutputFormat::Json | OutputFormat::Jsonl => BudgetFormat::Jsonl,
        }
    }

    pub(super) fn write_encoded(&mut self, bytes: &[u8]) -> anyhow::Result<()> {
        self.writer.write_all(bytes)?;
        self.writer.flush()?;
        Ok(())
    }

    pub(super) fn into_writer(self) -> W {
        self.writer
    }

    pub(super) fn init(&mut self, report: &InitReport) -> anyhow::Result<()> {
        let (kind, is_linked_worktree) = match report.kind {
            WorkspaceKind::Plain => ("plain", None),
            WorkspaceKind::Git { is_linked_worktree } => ("git", Some(is_linked_worktree)),
        };
        self.emit(
            "rhumbly.init.v1",
            InitFields {
                workspace_root: &report.workspace_root,
                kind,
                is_linked_worktree,
                index_db: &report.index_db,
            },
            format_args!(
                "init: {kind}  {}  index {}",
                escaped_path(&report.workspace_root),
                escaped_path(&report.index_db)
            ),
        )
    }

    pub(super) fn emit(
        &mut self,
        schema: &'static str,
        fields: impl Serialize,
        compact: fmt::Arguments<'_>,
    ) -> anyhow::Result<()> {
        self.emit_with(schema, &Notices::default(), fields, compact)
    }

    pub(crate) fn emit_path_filtered(
        &mut self,
        schema: &'static str,
        unmatched_path: Option<&str>,
        worktree_notice: Option<String>,
        fields: impl Serialize,
        compact: fmt::Arguments<'_>,
    ) -> anyhow::Result<()> {
        self.emit_with(
            schema,
            &notice::unmatched_path(unmatched_path).with(worktree_notice),
            fields,
            compact,
        )
    }

    /// Emits a result below the notices a reader needs first.
    fn emit_with(
        &mut self,
        schema: &'static str,
        notices: &Notices,
        fields: impl Serialize,
        compact: fmt::Arguments<'_>,
    ) -> anyhow::Result<()> {
        let envelope = Envelope {
            schema,
            notices,
            fields,
        };
        match self.format {
            OutputFormat::Compact => write!(self.writer, "{notices}{compact}")?,
            OutputFormat::Json if !self.compact_json => self
                .writer
                .write_all(&serde_json::to_vec_pretty(&envelope)?)?,
            OutputFormat::Json | OutputFormat::Jsonl => {
                self.writer.write_all(&serde_json::to_vec(&envelope)?)?
            }
        }
        writeln!(self.writer)?;
        self.writer.flush()?;
        Ok(())
    }
}

/// `  3 indexed  1 partial`: compact counters, without those that are zero.
fn nonzero(counts: &[(u64, &str)]) -> String {
    counts
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("  {count} {label}"))
        .collect()
}

/// Names the files a lookup left out because they no longer match the index.
fn changed_files(skipped: &rhumbly_search::Skipped) -> String {
    if skipped.stale_files == 0 {
        return String::new();
    }
    let paths: Vec<_> = skipped
        .stale_paths
        .iter()
        .take(5)
        .map(|path| escaped(path.as_str()))
        .collect();
    let more = if paths.len() < skipped.stale_files {
        ", …"
    } else {
        ""
    };
    format!(
        "  changed since indexing: {} files ({}{more})",
        skipped.stale_files,
        paths.join(", ")
    )
}

/// What the index could not parse in the languages that can hide a result of the query: those in
/// `asked`, or every one when `asked` is empty. A `partial` report never looks complete.
fn coverage_note(
    coverage: &BTreeMap<Language, LanguageCoverage>,
    asked: &BTreeSet<Language>,
    partial: bool,
    found: bool,
) -> String {
    // With no result and no language to go by, a list of files of every language helps nobody.
    if !found && asked.is_empty() {
        return coverage_count(coverage);
    }
    // JavaScript and TypeScript files call each other.
    let family = [Language::JavaScript, Language::TypeScript];
    let involved = |language: &Language| {
        asked.is_empty()
            || asked.contains(language)
            || (family.contains(language) && family.iter().any(|member| asked.contains(member)))
    };
    let note = |selected: &dyn Fn(&Language) -> bool| {
        rhumbly_daemon::extraction_coverage_text(
            coverage
                .iter()
                .filter(|(language, _)| selected(language))
                .map(|(language, counts)| (language.as_str(), counts)),
        )
    };
    let text = note(&involved);
    if text.is_empty() && partial && !note(&|_| true).is_empty() {
        let names: Vec<_> = asked.iter().map(|language| language.as_str()).collect();
        return format!("  {} fully parsed, other languages not", names.join(", "));
    }
    text
}

/// How many indexed files were not fully parsed, without naming any.
fn coverage_count(coverage: &BTreeMap<Language, LanguageCoverage>) -> String {
    let files: usize = coverage.values().map(|counts| counts.files).sum();
    let incomplete: usize = coverage
        .values()
        .map(|counts| counts.partial + counts.failed + counts.missing())
        .sum();
    match (files, incomplete) {
        (0, _) => "  no files in a supported language indexed".to_owned(),
        (_, 0) => String::new(),
        _ => format!(
            "  {incomplete} of {files} files not fully parsed; see `rhumbly status --coverage`"
        ),
    }
}

/// Freshness with the reasons behind it, such as `partial (extraction limit: large.md)`.
pub(super) fn coverage_header(
    freshness: rhumbly_core::Freshness,
    reasons: &[rhumbly_search::CoverageReason],
) -> String {
    let mut text = freshness.as_str().to_owned();
    if reasons.is_empty() {
        return text;
    }
    text.push_str(" (");
    for (index, reason) in reasons.iter().enumerate() {
        if index > 0 {
            text.push_str("; ");
        }
        text.push_str(reason.reason);
        for (index, path) in reason.paths.iter().enumerate() {
            text.push_str(if index == 0 { ": " } else { ", " });
            text.push_str(&escaped(path.as_str()));
        }
    }
    text.push(')');
    text
}

/// Escapes control and invisible formatting characters as `\u{..}` for terminal output.
///
/// Backslashes are deliberately left as-is so code snippets stay readable. A literal `\u{1b}`
/// in source is therefore indistinguishable from an escaped ESC in compact output; use
/// `--format json` when exact bytes matter.
/// [`escaped`] for a path, in the form that users and other programs expect.
pub(crate) fn escaped_path(path: &Path) -> String {
    escaped(&rhumbly_core::simplified(path).to_string_lossy())
}

pub(super) fn escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if needs_terminal_escape(character) {
            escaped.push_str(&character.escape_unicode().to_string());
        } else {
            escaped.push(character);
        }
    }
    escaped
}

pub(super) fn escaped_snippet(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if character == '\t' {
            escaped.push(' ');
        } else if needs_terminal_escape(character) {
            escaped.push_str(&character.escape_unicode().to_string());
        } else {
            escaped.push(character);
        }
    }
    escaped
}

pub(super) fn short_revision(revision: Option<&Revision>) -> &str {
    revision
        .and_then(|revision| revision.as_str().get(..7))
        .unwrap_or("-")
}

pub(super) fn plural(count: usize, singular: &'static str, plural: &'static str) -> &'static str {
    if count == 1 { singular } else { plural }
}

#[derive(Serialize)]
struct Envelope<'a, T> {
    schema: &'static str,
    #[serde(skip_serializing_if = "Notices::is_empty")]
    notices: &'a Notices,
    #[serde(flatten)]
    fields: T,
}

#[derive(Serialize)]
struct InitFields<'a> {
    #[serde(serialize_with = "rhumbly_core::serialize_simplified")]
    workspace_root: &'a Path,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_linked_worktree: Option<bool>,
    #[serde(serialize_with = "rhumbly_core::serialize_simplified")]
    index_db: &'a Path,
}

#[cfg(test)]
mod tests;
