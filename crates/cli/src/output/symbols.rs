use super::{
    Output, changed_files, coverage_note, escaped,
    notice::{Cut, Notices},
    search::{BudgetFields, RangeFields, SkippedFields, SnapshotFields, TruncationFields},
};
use rhumbly_core::{ByteRange, Certainty, Freshness, Language, RelativePath, Revision, SymbolKind};
use rhumbly_search::symbols::{
    LanguageCoverage, SymbolHit, SymbolProvenance, SymbolReport, SymbolRequest,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io::Write,
};

mod outline;
mod source;

impl<W: Write> Output<W> {
    pub(crate) fn symbols(
        &mut self,
        request: &SymbolRequest,
        report: &SymbolReport,
    ) -> anyhow::Result<()> {
        let compact = compact_text(request, report);
        let mut cut = Cut::from_truncation(
            "definitions",
            report.results.len(),
            &report.truncation,
            (request.limit, request.budget_bytes, report.budget_used),
        );
        // Candidates past a closed limit or budget are known but were not read.
        cut.total += report.unexamined_candidates;
        cut.at_least = report.candidate_cap_hit;
        cut.needed = report.whole_source_cost;
        let mut notices = Notices::from(cut.notice()).with(report.worktree_notice.clone());
        source::notices(&report.results, &mut notices);
        if report.results.is_empty()
            && report.unexamined_candidates == 0
            && !report.candidate_cap_hit
            && report.truncation.reason.is_none()
            && report.truncation.omitted_results == 0
            && report.skipped.stale_files == 0
            && report.worktree_notice.is_none()
            && report.skipped.invalid_index_entries == 0
        {
            let kinds = request
                .kinds
                .iter()
                .map(|kind| kind.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            notices.push(super::notice::unknown_name(
                &request.query,
                "",
                request.language.map(Language::as_str),
                (!kinds.is_empty()).then_some(kinds.as_str()),
            ));
        }
        self.emit_with(
            "rhumbly.symbol.v1",
            &notices,
            fields(request, report),
            format_args!("{compact}"),
        )
    }
}

fn fields<'a>(request: &'a SymbolRequest, report: &'a SymbolReport) -> SymbolFields<'a> {
    SymbolFields {
        snapshot: SnapshotFields {
            generation: report.generation,
            revision: report.revision.as_ref(),
            freshness: report.freshness,
            verification: "examined_candidates",
        },
        query: QueryFields {
            name: &request.query,
            kinds: &request.kinds,
            language: request.language.map(Language::as_str),
            ignore_case: request.ignore_case,
        },
        results: report.results.iter().map(ResultFields::from).collect(),
        truncation: SymbolTruncationFields {
            common: TruncationFields {
                truncated: report.truncation.reason.is_some(),
                omitted_results: report.truncation.omitted_results,
                omitted_is_lower_bound: report.truncation.omitted_is_lower_bound,
                reason: report.truncation.reason.map(|reason| reason.as_str()),
            },
            candidate_cap_hit: report.candidate_cap_hit,
        },
        coverage: CoverageFields::from(report),
        budget: BudgetFields {
            unit: "bytes",
            limit: request.budget_bytes,
            used: report.budget_used,
        },
        skipped: SymbolSkippedFields {
            common: SkippedFields::from(&report.skipped),
            invalid_index_entries: report.skipped.invalid_index_entries,
        },
    }
}

fn compact_text(request: &SymbolRequest, report: &SymbolReport) -> String {
    let mut text = String::new();
    for hit in &report.results {
        write_hit(&mut text, hit);
        source::write_snippet(&mut text, hit);
        source::write_source(&mut text, hit);
    }
    let _ = write!(text, "-- {} results", report.results.len());
    if let Some(reason) = report.truncation.reason {
        let _ = write!(text, " (truncated: {})", reason.as_str());
    }
    let _ = write!(text, " generation {}", report.generation);
    if report.freshness != Freshness::Fresh {
        let _ = write!(text, " {}", report.freshness.as_str());
    }
    // Without --lang, the languages of the results are the ones asked about.
    let asked = match request.language {
        Some(language) => BTreeSet::from([language]),
        None => report.results.iter().map(|hit| hit.language).collect(),
    };
    let partial = report.freshness == Freshness::Partial;
    text.push_str(&coverage_note(
        &report.coverage,
        &asked,
        partial,
        !report.results.is_empty(),
    ));
    if report.worktree_notice.is_none() {
        text.push_str(&changed_files(&report.skipped));
    }
    if report.unexamined_candidates > 0 {
        let _ = write!(
            text,
            "  {} unexamined candidates",
            report.unexamined_candidates
        );
    }
    text
}

fn write_hit(text: &mut String, hit: &SymbolHit) {
    let _ = writeln!(
        text,
        "{}:{}:{}: {} {}  {}",
        escaped(hit.path.as_str()),
        hit.line,
        hit.column,
        hit.kind.as_str(),
        escaped(&hit.qualified_name),
        escaped(&hit.signature),
    );
}

#[derive(Serialize)]
struct SnippetFields<'a> {
    text: &'a str,
    truncated: bool,
}

#[derive(Serialize)]
struct SymbolFields<'a> {
    snapshot: SnapshotFields<'a>,
    query: QueryFields<'a>,
    results: Vec<ResultFields<'a>>,
    truncation: SymbolTruncationFields,
    coverage: CoverageFields,
    budget: BudgetFields,
    skipped: SymbolSkippedFields<'a>,
}

#[derive(Serialize)]
struct QueryFields<'a> {
    name: &'a str,
    kinds: &'a [SymbolKind],
    language: Option<&'static str>,
    ignore_case: bool,
}

#[derive(Serialize)]
struct CoverageFields {
    languages: BTreeMap<&'static str, CoverageCount>,
    unexamined_candidates: usize,
    partial_extractions: usize,
}

impl From<&SymbolReport> for CoverageFields {
    fn from(report: &SymbolReport) -> Self {
        Self {
            languages: report
                .coverage
                .iter()
                .map(|(lang, count)| (lang.as_str(), CoverageCount::from(count)))
                .collect(),
            unexamined_candidates: report.unexamined_candidates,
            partial_extractions: report.partial_extractions,
        }
    }
}

#[derive(Serialize)]
struct SymbolTruncationFields {
    #[serde(flatten)]
    common: TruncationFields,
    candidate_cap_hit: bool,
}

#[derive(Serialize)]
struct SymbolSkippedFields<'a> {
    #[serde(flatten)]
    common: SkippedFields<'a>,
    invalid_index_entries: usize,
}

#[derive(Serialize)]
pub(super) struct CoverageCount {
    files: usize,
    extracted: usize,
    partial: usize,
    failed: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    partial_paths: Vec<RelativePath>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    failed_paths: Vec<RelativePath>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    missing_paths: Vec<RelativePath>,
}

impl From<&LanguageCoverage> for CoverageCount {
    fn from(coverage: &LanguageCoverage) -> Self {
        Self {
            files: coverage.files,
            extracted: coverage.extracted,
            partial: coverage.partial,
            failed: coverage.failed,
            partial_paths: coverage.partial_paths.clone(),
            failed_paths: coverage.failed_paths.clone(),
            missing_paths: coverage.missing_paths.clone(),
        }
    }
}

#[derive(Serialize)]
pub(super) struct ResultFields<'a> {
    path: &'a RelativePath,
    kind: SymbolKind,
    name: &'a str,
    qualified_name: &'a str,
    language: &'static str,
    line: u64,
    column: u64,
    byte_range: RangeFields,
    name_range: RangeFields,
    signature: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    snippet: Option<SnippetFields<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<source::SourceFields<'a>>,
    provenance: ProvenanceFields<'a>,
}

#[derive(Serialize)]
pub(super) struct ProvenanceFields<'a> {
    revision: Option<&'a Revision>,
    file_hash: String,
    extractor: &'a str,
    certainty: Certainty,
}

impl<'a> From<&'a SymbolHit> for ResultFields<'a> {
    fn from(hit: &'a SymbolHit) -> Self {
        let range = |range: ByteRange| RangeFields {
            start: range.start(),
            end: range.end(),
        };
        Self {
            path: &hit.path,
            kind: hit.kind,
            name: &hit.name,
            qualified_name: &hit.qualified_name,
            language: hit.language.as_str(),
            line: hit.line,
            column: hit.column,
            byte_range: range(hit.byte_range),
            name_range: range(hit.name_range),
            signature: &hit.signature,
            snippet: hit.snippet.as_ref().map(|snippet| SnippetFields {
                text: &snippet.text,
                truncated: snippet.truncated,
            }),
            source: hit.source.as_ref().map(source::SourceFields::from),
            provenance: ProvenanceFields::from(&hit.provenance),
        }
    }
}

impl<'a> From<&'a SymbolProvenance> for ProvenanceFields<'a> {
    fn from(provenance: &'a SymbolProvenance) -> Self {
        Self {
            revision: provenance.revision.as_ref(),
            file_hash: provenance.file_hash.to_string(),
            extractor: &provenance.extractor,
            certainty: provenance.certainty,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;
    use rhumbly_core::ContentHash;
    use rhumbly_search::{
        BudgetFormat,
        symbols::{SymbolProvenance, result_cost},
    };

    #[test]
    fn result_cost_bounds_the_results_array_in_every_format() {
        let range = ByteRange::new(u64::MAX, u64::MAX).expect("construct range");
        let hit = SymbolHit {
            path: RelativePath::new("a.cs").expect("path"),
            kind: SymbolKind::Constructor,
            name: "\u{1}".to_owned(),
            qualified_name: "\u{1}.\u{1}".to_owned(),
            language: Language::CSharp,
            line: u64::MAX,
            column: u64::MAX,
            byte_range: range,
            name_range: range,
            snippet: Some(rhumbly_search::Snippet {
                text: "\u{1}\t\r\n\n  x".to_owned(),
                truncated: true,
            }),
            source: Some(rhumbly_search::symbols::DefinitionSource {
                text: "\u{1}\t\r\n\n\tx".to_owned(),
                first_line: u64::MAX - 9,
                lines: 3,
                total_lines: usize::MAX,
                missing_cost: 0,
                next_line_cost: 0,
                lossy: false,
            }),
            signature: "\u{1}".repeat(400),
            provenance: SymbolProvenance {
                revision: Some(Revision::new("f".repeat(64)).expect("revision")),
                file_hash: ContentHash::new([0xff; 32]),
                extractor: "\u{1}".to_owned(),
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
        let pretty = serde_json::to_string_pretty(&envelope).expect("serialize envelope");
        let line = serde_json::to_string(&envelope).expect("serialize envelope");
        for (format, json) in [(BudgetFormat::Json, pretty), (BudgetFormat::Jsonl, line)] {
            let (_, array) = json.split_once('[').expect("array start");
            let (body, _) = array.rsplit_once(']').expect("array end");
            let bytes = body.len() + 2;
            assert!(bytes <= 2 * result_cost(format, &hit), "{format:?} {bytes}");
        }
        let mut compact = String::new();
        write_hit(&mut compact, &hit);
        source::write_snippet(&mut compact, &hit);
        source::write_source(&mut compact, &hit);
        assert_eq!(compact.len(), result_cost(BudgetFormat::Compact, &hit));
    }
}
