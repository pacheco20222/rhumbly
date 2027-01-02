use crate::output::{
    search::{BudgetFields, SkippedFields, SnapshotFields, TruncationFields},
    symbols::{CoverageCount, ResultFields},
    traces::ObservedSection,
};
use rhumbly_core::{Language, SymbolKind};
use rhumbly_search::calls::{CallQuery, CallReport, CallRequest, CallResults};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

mod results;
mod supplement;

use super::{endpoints::EndpointFields, unlinked::UnlinkedFields};
use results::Results;
use supplement::TextFields;

#[derive(Serialize)]
pub(super) struct Fields<'a> {
    snapshot: SnapshotFields<'a>,
    query: QueryFields<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    targets: Option<Vec<ResultFields<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    definitions: Option<Vec<ResultFields<'a>>>,
    results: Results<'a>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    text_matches: Vec<TextFields<'a>>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    base_declarations: &'a [String],
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    more_base_declarations: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    endpoints: Vec<EndpointFields<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unlinked_calls: Option<UnlinkedFields<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    calls_not_linked: Option<NotLinked>,
    #[serde(skip_serializing_if = "Option::is_none")]
    uncalled_type: Option<&'static str>,
    truncation: CallTruncation<'a>,
    coverage: CoverageFields,
    budget: BudgetFields,
    skipped: CallSkipped<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    observed: Option<ObservedSection<'a>>,
}

impl<'a> Fields<'a> {
    pub(super) fn new(
        request: &'a CallRequest,
        report: &'a CallReport,
        observed: Option<ObservedSection<'a>>,
        all_candidates: bool,
    ) -> Self {
        let roots = || report.roots.iter().map(ResultFields::from).collect();
        Self {
            snapshot: SnapshotFields {
                generation: report.generation,
                revision: report.revision.as_ref(),
                freshness: report.freshness,
                verification: "examined_candidates",
            },
            query: QueryFields::new(request),
            targets: matches!(report.results, CallResults::Callers(_)).then(roots),
            definitions: matches!(report.results, CallResults::Callees(_)).then(roots),
            results: Results::new(&report.results, all_candidates),
            text_matches: report.text_matches.iter().map(TextFields::from).collect(),
            base_declarations: &report.base_declarations.names,
            more_base_declarations: report.base_declarations.more
                && !report.base_declarations.names.is_empty(),
            endpoints: report.endpoints.iter().map(EndpointFields::from).collect(),
            unlinked_calls: UnlinkedFields::new(&report.unlinked_calls),
            calls_not_linked: (report.calls_not_linked.count > 0).then_some(NotLinked {
                count: report.calls_not_linked.count,
                at_least: report.calls_not_linked.at_least,
            }),
            uncalled_type: report.uncalled_type.map(SymbolKind::as_str),
            truncation: CallTruncation::new(report),
            coverage: CoverageFields::from(report),
            budget: BudgetFields {
                unit: "bytes",
                limit: request.budget_bytes,
                used: report.budget_used,
            },
            skipped: CallSkipped {
                common: SkippedFields::from(&report.skipped),
                invalid_index_entries: report.skipped.invalid_index_entries,
            },
            observed,
        }
    }
}

#[derive(Serialize)]
struct NotLinked {
    count: usize,
    at_least: bool,
}

#[derive(Serialize)]
struct QueryFields<'a> {
    name: &'a str,
    language: Option<&'static str>,
    ignore_case: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    qualifier: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    depth: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_depth: Option<usize>,
}

impl<'a> QueryFields<'a> {
    fn new(request: &'a CallRequest) -> Self {
        let (qualifier, depth) = match &request.operation {
            CallQuery::Refs { qualifier } => (qualifier.as_deref(), None),
            CallQuery::Callers { depth } => (None, Some(*depth)),
            CallQuery::Callees | CallQuery::Path { .. } => (None, None),
        };
        let (to, max_depth) = match &request.operation {
            CallQuery::Path { to, max_depth } => (Some(to.as_str()), Some(*max_depth)),
            _ => (None, None),
        };
        Self {
            name: &request.query,
            language: request.language.map(Language::as_str),
            ignore_case: request.ignore_case,
            qualifier,
            depth,
            to,
            max_depth,
        }
    }
}

#[derive(Serialize)]
struct CallTruncation<'a> {
    #[serde(flatten)]
    common: TruncationFields,
    candidate_cap_hit: bool,
    frontier_unexpanded: bool,
    omitted_paths: usize,
    reasons: &'a BTreeSet<&'static str>,
}

impl<'a> CallTruncation<'a> {
    fn new(report: &'a CallReport) -> Self {
        let reasons = &report.truncation_reasons;
        Self {
            common: TruncationFields {
                truncated: !reasons.is_empty(),
                omitted_results: report.omitted_results,
                omitted_is_lower_bound: !reasons.is_empty(),
                reason: report.truncation_reason,
            },
            candidate_cap_hit: reasons.contains("candidate_cap"),
            frontier_unexpanded: report.frontier_unexpanded,
            omitted_paths: report.omitted_paths,
            reasons,
        }
    }
}

#[derive(Serialize)]
struct CallSkipped<'a> {
    #[serde(flatten)]
    common: SkippedFields<'a>,
    invalid_index_entries: usize,
}

#[derive(Serialize)]
struct CoverageFields {
    languages: BTreeMap<&'static str, CoverageCount>,
    missing_extractions: usize,
    partial_extractions: usize,
}

impl From<&CallReport> for CoverageFields {
    fn from(report: &CallReport) -> Self {
        Self {
            languages: report
                .coverage
                .iter()
                .map(|(lang, counts)| (lang.as_str(), CoverageCount::from(counts)))
                .collect(),
            missing_extractions: report.missing_extractions,
            partial_extractions: report.partial_extractions,
        }
    }
}
