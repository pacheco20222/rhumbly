//! The one line that says what a report leaves out and how to see it.

use super::{ImpactReport, Presentation, file_set_incomplete};
use crate::{MAX_BUDGET_BYTES, MAX_LIMIT};
use std::collections::BTreeSet;

pub(super) struct Counts {
    tests: usize,
    dependents: usize,
    files: usize,
    symbols: usize,
    contracts: usize,
    usages: usize,
}

impl Counts {
    pub(super) fn new(report: &ImpactReport) -> Self {
        Self {
            tests: report.tests.len() + report.omitted_tests,
            dependents: report.dependents.len() + report.omitted_dependents,
            files: report.changed_files.len(),
            symbols: report.changed_symbols.len(),
            contracts: report.affected_contracts.len(),
            usages: report.type_usages.len(),
        }
    }

    fn sections(&self, report: &ImpactReport) -> [(usize, usize, &'static str); 6] {
        [
            (report.tests.len(), self.tests, "tests"),
            (report.dependents.len(), self.dependents, "dependents"),
            (report.changed_files.len(), self.files, "changed files"),
            (
                report.changed_symbols.len(),
                self.symbols,
                "changed symbols",
            ),
            (report.affected_contracts.len(), self.contracts, "contracts"),
            (report.type_usages.len(), self.usages, "type usages"),
        ]
    }
}

impl ImpactReport {
    pub(super) fn set_notice(&mut self, totals: &Counts, full_bytes: Option<usize>) {
        self.notices.clear();
        let details: BTreeSet<_> = self
            .uncertainty
            .iter()
            .filter_map(|item| item.detail)
            .collect();
        if self.has_no_test_to_show(totals) {
            self.notices.push(self.no_test_notice(&details));
            return;
        }
        let Some(advice) = self.cut_advice(&details, full_bytes) else {
            return;
        };
        let sections = totals.sections(self);
        let (shown, total, noun) = if matches!(self.presentation, Presentation::Affected(_)) {
            sections[0]
        } else {
            sections
                .into_iter()
                .find(|(shown, total, _)| shown < total)
                .unwrap_or_else(|| {
                    if self.file_set_partial {
                        sections[2]
                    } else if details.contains("changed_symbols_limit") {
                        sections[3]
                    } else if details.contains("type_usage_limit") {
                        sections[5]
                    } else {
                        sections[1]
                    }
                })
        };
        let incomplete = match noun {
            "changed files" => self.file_set_partial || file_set_incomplete(&self.uncertainty),
            _ => details
                .iter()
                .any(|detail| !matches!(*detail, "budget" | "dependents_limit")),
        };
        let minimum = if incomplete { "at least " } else { "" };
        self.notices.push(if total == 0 {
            format!("no {noun} found in a partial result; {advice}")
        } else {
            format!("showing {shown} of {minimum}{total} {noun}; {advice}")
        });
    }

    /// `tests --affected` found changed files and no test for them.
    fn has_no_test_to_show(&self, totals: &Counts) -> bool {
        matches!(self.presentation, Presentation::Affected(_))
            && totals.tests == 0
            && !self.changed_files.is_empty()
    }

    fn no_test_notice(&self, details: &BTreeSet<&str>) -> String {
        let mut notice = format!("no tests found within --depth {}", self.depth);
        if self.deeper_callers {
            notice.push_str("; deeper callers exist, raise --depth (at most 3)");
        }
        if details.contains("query_timeout") {
            notice.push_str("; raise --timeout");
        }
        notice
    }

    fn cut_advice(&self, details: &BTreeSet<&str>, full_bytes: Option<usize>) -> Option<String> {
        let limit = details.iter().any(|detail| detail.ends_with("_limit"));
        let mut advice = if let Some(bytes) = full_bytes {
            if bytes <= MAX_BUDGET_BYTES {
                format!("use --budget {bytes}")
            } else {
                "narrow the query".to_owned()
            }
        } else if limit && self.limit < MAX_LIMIT {
            return Some("raise --limit".to_owned());
        } else if details.contains("query_timeout") {
            return Some("raise --timeout".to_owned());
        } else if details
            .iter()
            .any(|detail| *detail != "partial_index_coverage")
        {
            return Some("review uncertainty".to_owned());
        } else {
            return None;
        };
        if limit && self.limit < MAX_LIMIT {
            advice.push_str(" and raise --limit");
        } else if details.contains("query_timeout") {
            advice.push_str(" and raise --timeout");
        }
        Some(advice)
    }
}
