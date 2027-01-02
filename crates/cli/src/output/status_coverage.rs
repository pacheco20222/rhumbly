use super::{escaped, nonzero};
use rhumbly_core::RelativePath;
use rhumbly_index::{StatusCoverage, StatusLanguageCoverage};
use serde::Serialize;
use std::fmt::Write;

/// Incomplete files named per language in compact output.
const SHOWN_PATHS: usize = 20;

#[derive(Serialize)]
pub(super) struct CoverageFields<'a> {
    languages: Vec<LanguageFields<'a>>,
    manifests: &'a [RelativePath],
    manifests_truncated: bool,
}

#[derive(Serialize)]
struct LanguageFields<'a> {
    language: &'static str,
    extractor: Option<&'static str>,
    indexed_files: usize,
    extracted_files: usize,
    partial_files: usize,
    symbols: u64,
    references: u64,
    skipped_files: usize,
    unsupported_files: usize,
    error_files: usize,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    partial_paths: &'a [RelativePath],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    failed_paths: &'a [RelativePath],
}

impl<'a> From<&'a StatusCoverage> for CoverageFields<'a> {
    fn from(coverage: &'a StatusCoverage) -> Self {
        Self {
            languages: coverage
                .languages
                .iter()
                .map(LanguageFields::from)
                .collect(),
            manifests: &coverage.manifests,
            manifests_truncated: coverage.manifests_truncated,
        }
    }
}

impl<'a> From<&'a StatusLanguageCoverage> for LanguageFields<'a> {
    fn from(row: &'a StatusLanguageCoverage) -> Self {
        Self {
            language: row.language,
            extractor: row.extractor,
            indexed_files: row.counts.indexed_files,
            extracted_files: row.counts.extracted_files,
            partial_files: row.counts.partial_files,
            symbols: row.counts.symbols,
            references: row.counts.references,
            skipped_files: row.skipped_files,
            unsupported_files: row.unsupported_files,
            error_files: row.counts.error_files,
            partial_paths: &row.counts.partial_paths,
            failed_paths: &row.counts.failed_paths,
        }
    }
}

pub(super) fn compact(fields: &CoverageFields<'_>) -> String {
    let mut output = String::from("\ncoverage:");
    if fields.languages.is_empty() {
        output.push_str(" no published generation");
    }
    for row in &fields.languages {
        let counts = nonzero(&[
            (row.indexed_files as u64, "indexed"),
            (row.extracted_files as u64, "extracted"),
            (row.partial_files as u64, "partial"),
            (row.symbols, "symbols"),
            (row.references, "references"),
            (row.skipped_files as u64, "skipped"),
            (row.unsupported_files as u64, "unsupported"),
            (row.error_files as u64, "errors"),
        ]);
        if !counts.is_empty() {
            let extractor = row.extractor.unwrap_or("-");
            let _ = write!(output, "\n  {}  {extractor}{counts}", row.language);
            write_incomplete(&mut output, row);
        }
    }
    let truncation = if fields.manifests_truncated {
        " (truncated)"
    } else {
        ""
    };
    let _ = write!(
        output,
        "\n  manifests: {}{truncation}",
        fields.manifests.len()
    );
    for path in fields.manifests {
        let _ = write!(output, "\n    {}", escaped(path.as_str()));
    }
    output
}

fn write_incomplete(output: &mut String, row: &LanguageFields<'_>) {
    let listed = (row.partial_paths.iter().map(|path| ("partly", path)))
        .chain(row.failed_paths.iter().map(|path| ("failed", path)));
    let mut shown = 0;
    for (kind, path) in listed.take(SHOWN_PATHS) {
        let _ = write!(output, "\n    {kind}: {}", escaped(path.as_str()));
        shown += 1;
    }
    let more = (row.partial_files + row.error_files).saturating_sub(shown);
    if more > 0 {
        let _ = write!(output, "\n    and {more} more");
    }
}
