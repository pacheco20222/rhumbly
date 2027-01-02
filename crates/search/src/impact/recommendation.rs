use super::{FILES_NOT_COMPARED, ImpactReport, NO_CHANGES};
use rhumbly_core::{Certainty, Freshness};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TestScope {
    TargetedWithCaveats,
    FullSuiteRecommended,
}

impl TestScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TargetedWithCaveats => "targeted_with_caveats",
            Self::FullSuiteRecommended => "full_suite_recommended",
        }
    }
}

#[derive(Clone, Serialize)]
pub struct TestRecommendation {
    pub scope: TestScope,
    pub reasons: BTreeSet<&'static str>,
}

impl TestRecommendation {
    pub(super) fn new() -> Self {
        Self {
            scope: TestScope::TargetedWithCaveats,
            reasons: BTreeSet::new(),
        }
    }

    pub fn require_full_suite(&mut self, reason: &'static str) {
        self.scope = TestScope::FullSuiteRecommended;
        self.reasons.insert(reason);
    }
}

pub(super) fn update(report: &mut ImpactReport) {
    let recommendation = &mut report.test_recommendation;
    let unchanged = [
        (NO_CHANGES, TestScope::TargetedWithCaveats),
        (FILES_NOT_COMPARED, TestScope::FullSuiteRecommended),
    ]
    .into_iter()
    .find(|(reason, _)| report.uncertainty.iter().any(|item| item.reason == *reason));
    if let Some((reason, scope)) = unchanged {
        recommendation.scope = scope;
        recommendation.reasons = BTreeSet::from([reason]);
        return;
    }
    if report.freshness != Freshness::Fresh {
        recommendation.require_full_suite("partial_or_stale_index");
    }
    let tests_found = !report.tests.is_empty() || report.omitted_tests > 0;
    if !tests_found {
        recommendation.require_full_suite("no_impacted_tests_found");
    }
    if report
        .dependents
        .iter()
        .flat_map(|dependent| &dependent.impact_paths)
        .any(|path| matches!(path.certainty, Certainty::Inferred | Certainty::Unresolved))
    {
        recommendation.require_full_suite("uncertain_call_paths");
    }
    for item in &report.uncertainty {
        let reason = match item.reason {
            "no_test_markers_found" if !tests_found => continue,
            "stale_index" => "partial_or_stale_index",
            "unsupported_language_files"
            | "dynamic_calls_in_changed_files"
            | "unsupported_calls_in_changed_files"
            | "binary_changed_files" => "unsupported_language_or_dynamic_calls",
            "truncated" => "truncated_dependents",
            reason => reason,
        };
        recommendation.require_full_suite(reason);
    }
}
