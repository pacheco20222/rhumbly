//! Shared assertion and query helpers for PHP route integration tests.

use crate::common;
use rhumbly_core::Certainty;
use rhumbly_search::application::{ApplicationRequest, ApplicationResponse, application};
use std::{path::Path, sync::Mutex};

// Keep the two CPU-intensive PHP parser fixtures from competing for the adapter's
// fixed wall-clock extraction budget.
pub static LARGE_PHP_FIXTURE: Mutex<()> = Mutex::new(());

pub type YiiRow<'a> = (&'a str, Option<&'a str>, Certainty);

pub type LaravelRow<'a> = (
    &'a str,
    Option<&'a str>,
    Certainty,
    Option<&'a str>,
    Vec<&'a str>,
);

pub struct YiiCase<'a> {
    pub name: &'a str,
    pub files: &'a [(&'a str, &'a [u8])],
    pub expected: &'a [YiiRow<'a>],
}

pub struct LaravelCase<'a> {
    pub name: &'a str,
    pub files: &'a [(&'a str, &'a [u8])],
    pub expected: Vec<LaravelRow<'a>>,
}

pub fn route_report(repo: &Path) -> ApplicationResponse {
    application(&ApplicationRequest {
        repo: repo.to_owned(),
        category: Some("route".into()),
        limit: 200,
        ..ApplicationRequest::default()
    })
    .expect("route report")
}

pub fn route_rows(report: &ApplicationResponse) -> Vec<YiiRow<'_>> {
    let mut rows: Vec<_> = report
        .facts
        .iter()
        .map(|hit| {
            (
                hit.fact.name.as_str(),
                hit.fact.target.as_deref(),
                hit.fact.certainty,
            )
        })
        .collect();
    rows.sort_by_key(|(name, target, _)| (*name, *target));
    rows
}

pub fn laravel_rows(report: &ApplicationResponse) -> Vec<LaravelRow<'_>> {
    let mut rows: Vec<_> = report
        .facts
        .iter()
        .map(|hit| {
            (
                hit.fact.name.as_str(),
                hit.fact.target.as_deref(),
                hit.fact.certainty,
                hit.fact.handler.as_deref(),
                hit.fact
                    .middleware
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    rows.sort_by(|left, right| (left.0, left.1, left.3).cmp(&(right.0, right.1, right.3)));
    rows
}

pub fn assert_yii_cases(cases: &[YiiCase<'_>]) {
    for case in cases {
        let repo = common::indexed(case.files);
        let report = route_report(repo.path());
        assert_eq!(route_rows(&report), case.expected, "case: {}", case.name);
    }
}

pub fn assert_laravel_cases(cases: &[LaravelCase<'_>]) {
    for case in cases {
        let repo = common::indexed(case.files);
        let report = route_report(repo.path());
        assert_eq!(laravel_rows(&report), case.expected, "case: {}", case.name);
    }
}
