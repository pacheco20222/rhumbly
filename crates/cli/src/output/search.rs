use super::{
    Output, escaped, escaped_snippet,
    notice::{Cut, unmatched_path},
};
use rhumbly_core::RelativePath;
use rhumbly_core::{ByteRange, Freshness, Revision};
use rhumbly_index::GenerationId;
use rhumbly_search::{SearchHit, SearchReport, SearchRequest, Skipped, Snippet};
use serde::Serialize;
use std::{fmt::Write as _, io::Write};

impl<W: Write> Output<W> {
    pub(crate) fn search(
        &mut self,
        request: &SearchRequest,
        report: &SearchReport,
    ) -> anyhow::Result<()> {
        let fields = SearchFields {
            snapshot: SnapshotFields {
                generation: report.generation,
                revision: report.revision.as_ref(),
                freshness: report.freshness,
                verification: "examined_files",
            },
            query: QueryFields {
                pattern: &request.pattern,
                mode: request.mode.as_str(),
                ignore_case: request.ignore_case,
                language: request.language.map(rhumbly_core::Language::as_str),
                path: request.path.as_deref(),
            },
            coverage: CoverageFields {
                examined_files: report.coverage.examined_files,
                unexamined_files: report.coverage.unexamined_files,
            },
            results: report.hits.iter().map(ResultFields::from).collect(),
            truncation: TruncationFields {
                truncated: report.truncation.reason.is_some(),
                omitted_results: report.truncation.omitted_results,
                omitted_is_lower_bound: report.truncation.omitted_is_lower_bound,
                reason: report.truncation.reason.map(|reason| reason.as_str()),
            },
            budget: BudgetFields {
                unit: "bytes",
                limit: request.budget_bytes,
                used: report.budget_used,
            },
            skipped: SkippedFields::from(&report.skipped),
        };
        let compact = compact_text(report);
        let cut = Cut::from_truncation(
            "matches",
            report.hits.len(),
            &report.truncation,
            (request.limit, request.budget_bytes, report.budget_used),
        );
        let mut notices =
            unmatched_path(report.unmatched_path.as_deref()).with(report.worktree_notice.clone());
        if let Some(notice) = cut.notice() {
            notices.push(notice);
        }
        self.emit_with(
            "rhumbly.search.v1",
            &notices,
            fields,
            format_args!("{compact}"),
        )
    }
}

fn compact_text(report: &SearchReport) -> String {
    let mut text = String::new();
    for hit in &report.hits {
        write_hit(&mut text, hit);
    }
    let _ = write!(text, "-- {} results", report.hits.len());
    if let Some(reason) = report.truncation.reason {
        let _ = write!(text, " (truncated: {})", reason.as_str());
    }
    let _ = write!(text, " generation {}", report.generation);
    if report.coverage.unexamined_files > 0 {
        let _ = write!(
            text,
            " unexamined: {} files",
            report.coverage.unexamined_files
        );
    }
    if report.freshness == Freshness::Partial {
        let _ = write!(text, " partial: {} stale files", report.skipped.stale_files);
        if let Some(path) = report.skipped.stale_paths.first() {
            let _ = write!(text, " ({})", escaped(path.as_str()));
        }
    }
    text
}

fn write_hit(text: &mut String, hit: &SearchHit) {
    let path = escaped(hit.path.as_str());
    let _ = match (&hit.line, &hit.column, &hit.snippet) {
        (Some(line), Some(column), Some(snippet)) => writeln!(
            text,
            "{path}:{line}:{column}: {}",
            escaped_snippet(&snippet.text)
        ),
        _ => writeln!(text, "{path}"),
    };
}

#[derive(Serialize)]
struct SearchFields<'a> {
    snapshot: SnapshotFields<'a>,
    query: QueryFields<'a>,
    coverage: CoverageFields,
    results: Vec<ResultFields<'a>>,
    truncation: TruncationFields,
    budget: BudgetFields,
    skipped: SkippedFields<'a>,
}

#[derive(Serialize)]
pub(super) struct SnapshotFields<'a> {
    pub(super) generation: GenerationId,
    pub(super) revision: Option<&'a Revision>,
    pub(super) freshness: Freshness,
    pub(super) verification: &'static str,
}

#[derive(Serialize)]
struct CoverageFields {
    examined_files: usize,
    unexamined_files: usize,
}

#[derive(Serialize)]
struct QueryFields<'a> {
    pattern: &'a str,
    mode: &'static str,
    ignore_case: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<&'a str>,
}

#[derive(Serialize)]
pub(super) struct TruncationFields {
    pub(super) truncated: bool,
    pub(super) omitted_results: usize,
    pub(super) omitted_is_lower_bound: bool,
    pub(super) reason: Option<&'static str>,
}

#[derive(Serialize)]
pub(super) struct BudgetFields {
    pub(super) unit: &'static str,
    pub(super) limit: usize,
    pub(super) used: usize,
}

#[derive(Serialize)]
struct ResultFields<'a> {
    kind: &'static str,
    path: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    column: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    byte_range: Option<RangeFields>,
    #[serde(skip_serializing_if = "Option::is_none")]
    snippet: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    snippet_truncated: Option<bool>,
    provenance: ProvenanceFields<'a>,
}

#[derive(Serialize)]
pub(super) struct RangeFields {
    pub(super) start: u64,
    pub(super) end: u64,
}

#[derive(Serialize)]
struct ProvenanceFields<'a> {
    revision: Option<&'a Revision>,
    file_hash: Option<String>,
    extractor: &'static str,
    certainty: &'static str,
}

impl<'a> From<&'a SearchHit> for ResultFields<'a> {
    fn from(hit: &'a SearchHit) -> Self {
        let snippet: Option<&Snippet> = hit.snippet.as_ref();
        Self {
            kind: hit.kind.as_str(),
            path: hit.path.as_str(),
            line: hit.line,
            column: hit.column,
            byte_range: hit.byte_range.map(|range: ByteRange| RangeFields {
                start: range.start(),
                end: range.end(),
            }),
            snippet: snippet.map(|snippet| snippet.text.as_str()),
            snippet_truncated: snippet.map(|snippet| snippet.truncated),
            provenance: ProvenanceFields {
                revision: hit.provenance.revision.as_ref(),
                file_hash: hit.provenance.file_hash.map(|hash| hash.to_string()),
                extractor: hit.provenance.extractor,
                certainty: hit.provenance.certainty.as_str(),
            },
        }
    }
}

#[derive(Serialize)]
pub(super) struct SkippedFields<'a> {
    stale_files: usize,
    stale_paths: &'a [RelativePath],
    oversized: usize,
    unstable: usize,
    binary_files: usize,
    non_utf8_matches: usize,
}

impl<'a> From<&'a Skipped> for SkippedFields<'a> {
    fn from(skipped: &'a Skipped) -> Self {
        Self {
            stale_files: skipped.stale_files,
            stale_paths: &skipped.stale_paths,
            oversized: skipped.oversized,
            unstable: skipped.unstable,
            binary_files: skipped.binary_files,
            non_utf8_matches: skipped.non_utf8_matches,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;
    use rhumbly_core::{Certainty, ContentHash, RelativePath};
    use rhumbly_search::{BudgetFormat, HitKind, Provenance, result_cost};

    /// The largest fixed text a result can carry: 64-character digests and seven-digit numbers.
    #[test]
    fn result_cost_bounds_the_worst_case_result_in_every_format() {
        let largest = 8_388_607;
        let mut hit = SearchHit {
            kind: HitKind::Content,
            path: RelativePath::new("p").expect("path"),
            line: Some(largest),
            column: Some(largest),
            byte_range: Some(ByteRange::new(largest, largest).expect("range")),
            snippet: Some(Snippet {
                text: "\u{1}\"\u{7f}\t".to_owned(),
                truncated: true,
            }),
            provenance: Provenance {
                revision: Some(Revision::new("f".repeat(64)).expect("revision")),
                file_hash: Some(ContentHash::new([0xff; 32])),
                extractor: rhumbly_search::LEXICAL_EXTRACTOR,
                certainty: Certainty::Explicit,
            },
        };
        #[derive(Serialize)]
        struct Envelope<'a> {
            results: [ResultFields<'a>; 2],
        }
        let envelope = Envelope {
            results: [ResultFields::from(&hit), ResultFields::from(&hit)],
        };
        let pretty = serde_json::to_string_pretty(&envelope).expect("serialize");
        let line = serde_json::to_string(&envelope).expect("serialize");
        for (format, json) in [(BudgetFormat::Json, pretty), (BudgetFormat::Jsonl, line)] {
            let (_, array) = json.split_once('[').expect("array start");
            let (body, _) = array.rsplit_once(']').expect("array end");
            let bytes = body.len() + 2;
            assert!(bytes <= 2 * result_cost(format, &hit), "{format:?} {bytes}");
        }
        let mut compact = String::new();
        write_hit(&mut compact, &hit);
        assert!(compact.len() <= result_cost(BudgetFormat::Compact, &hit));
        hit.snippet = None;
        hit.line = None;
        hit.column = None;
        let mut path = String::new();
        write_hit(&mut path, &hit);
        assert_eq!(path.len(), result_cost(BudgetFormat::Compact, &hit));
    }
}
