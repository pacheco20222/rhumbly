//! Projection of an impact report onto the tests an agent may need to run.

use super::{ImpactError, ImpactReport, ImpactTest, TestReason, Uncertainty};
use rhumbly_core::{Certainty, Freshness, RelativePath, Revision};
use serde::Serialize;
use std::collections::BTreeSet;

pub const SCHEMA: &str = "rhumbly.tests.v1";

/// What to run after reading the report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Recommendation {
    /// The report recorded no uncertainty, or every tracked file matches the base.
    ReportedTests,
    /// Uncertainty is present, so the recorded tests are not a safe subset.
    FullSuite,
}

impl Recommendation {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::ReportedTests => "reported_tests",
            Self::FullSuite => "full_suite",
        }
    }
}

/// One potentially affected test, joined to its dependent.
#[derive(Serialize)]
pub struct AffectedTest {
    pub path: RelativePath,
    pub name: String,
    pub reason: TestReason,
    pub certainty: Certainty,
}

/// Tests selected from one impact report. This is not a claim that the suite is complete.
#[derive(Serialize)]
pub struct AffectedTests {
    pub schema: &'static str,
    pub base_revision: Revision,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    pub freshness: Freshness,
    pub tests: Vec<AffectedTest>,
    pub uncertainty: BTreeSet<Uncertainty>,
    pub recommendation: Recommendation,
    pub test_recommendation: super::TestRecommendation,
}

pub fn affected_tests(report: &ImpactReport) -> Result<AffectedTests, ImpactError> {
    let mut tests = Vec::with_capacity(report.tests.len());
    for test in &report.tests {
        tests.push(project_test(report, test)?);
    }
    let recommendation =
        if report.test_recommendation.scope == super::TestScope::TargetedWithCaveats {
            Recommendation::ReportedTests
        } else {
            Recommendation::FullSuite
        };
    Ok(AffectedTests {
        schema: SCHEMA,
        base_revision: report.base_revision.clone(),
        notices: report.notices.clone(),
        freshness: report.freshness,
        tests,
        uncertainty: report.uncertainty.clone(),
        recommendation,
        test_recommendation: report.test_recommendation.clone(),
    })
}

pub(super) fn project_test(
    report: &ImpactReport,
    test: &ImpactTest,
) -> Result<AffectedTest, ImpactError> {
    let index = report
        .dependents
        .binary_search_by_key(&test.dependent_key, |dependent| dependent.key)
        .map_err(|_| ImpactError::DanglingTest(test.dependent_key))?;
    let dependent = &report.dependents[index];
    Ok(AffectedTest {
        path: dependent.path.clone(),
        name: dependent.name.clone(),
        reason: test.reason,
        certainty: dependent.certainty,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::{Recommendation, affected_tests};
    use crate::impact::{ImpactReport, ImpactTest, TestReason};
    use rhumbly_core::Revision;

    fn report() -> ImpactReport {
        ImpactReport::new(Revision::new("a".repeat(40)).expect("revision"), 1_000_000)
            .expect("report")
    }

    #[test]
    fn an_empty_report_recommends_the_full_suite() {
        let view = affected_tests(&report().finish().expect("finish")).expect("project");
        assert_eq!(view.schema, super::SCHEMA);
        assert!(view.tests.is_empty());
        assert_eq!(view.recommendation, Recommendation::FullSuite);
        assert!(
            view.test_recommendation
                .reasons
                .contains("no_impacted_tests_found")
        );
    }

    #[test]
    fn uncertainty_recommends_the_full_suite() {
        let mut report = report();
        report.note("candidate_links");
        let view = affected_tests(&report.finish().expect("finish")).expect("project");
        assert_eq!(view.recommendation, Recommendation::FullSuite);
        assert!(
            view.uncertainty
                .iter()
                .any(|item| item.reason == "candidate_links")
        );
    }

    #[test]
    fn a_test_without_its_dependent_is_an_error() {
        let mut report = report();
        report.tests.push(ImpactTest {
            dependent_key: 0,
            reason: TestReason::Marker,
        });
        assert!(matches!(
            affected_tests(&report),
            Err(crate::impact::ImpactError::DanglingTest(0))
        ));
    }
}
