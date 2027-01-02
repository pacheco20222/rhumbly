//! Statements about an answer that must be read before its results.

use rhumbly_search::{MAX_BUDGET_BYTES, MAX_LIMIT, Truncation, TruncationReason};
use serde::Serialize;
use std::fmt::{self, Write as _};

/// Notices in reading order. Compact output prints them above the results, one per line, and
/// JSON lists them before every other field except the schema.
#[derive(Default, Serialize)]
#[serde(transparent)]
pub(super) struct Notices(Vec<String>);

impl Notices {
    pub(super) fn push(&mut self, notice: String) {
        self.0.push(notice);
    }

    pub(super) fn with(mut self, notice: Option<String>) -> Self {
        self.0.splice(..0, notice);
        self
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// `role` completes the sentence for commands that only look up some kinds of definition.
pub(super) fn unknown_name(
    name: &str,
    role: &str,
    language: Option<&str>,
    kind: Option<&str>,
) -> String {
    let mut notice = format!(
        "no indexed definition is named `{}`{role}",
        super::escaped(name)
    );
    if let Some(language) = language {
        let _ = write!(notice, " with --lang {language}");
    }
    if let Some(kind) = kind {
        let _ = write!(notice, " with --kind {kind}");
    }
    notice
}

pub(super) fn unmatched_path(path: Option<&str>) -> Notices {
    Notices::from(
        path.map(|path| format!("--path `{}` matches no indexed file", super::escaped(path))),
    )
}

impl From<Option<String>> for Notices {
    fn from(notice: Option<String>) -> Self {
        Self(notice.into_iter().collect())
    }
}

impl fmt::Display for Notices {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|notice| writeln!(out, "{notice}"))
    }
}

/// How much of an answer is shown and what bounded it.
pub(super) struct Cut {
    /// Plural name of the results.
    pub(super) noun: &'static str,
    /// What the shown results themselves lack.
    pub(super) missing_detail: Option<&'static str>,
    pub(super) shown: usize,
    /// Known results, shown or not.
    pub(super) total: usize,
    /// More results than `total` may exist.
    pub(super) at_least: bool,
    /// Wire label of the bound that was reached.
    pub(super) reason: Option<&'static str>,
    pub(super) limit: usize,
    pub(super) budget: usize,
    pub(super) budget_used: usize,
    /// Estimated bytes for every result, when known better than from the average of those shown.
    pub(super) needed: Option<usize>,
}

impl Cut {
    /// `bounds` holds the result limit, the byte budget and the bytes charged to it.
    pub(super) fn from_truncation(
        noun: &'static str,
        shown: usize,
        truncation: &Truncation,
        bounds: (usize, usize, usize),
    ) -> Self {
        let (limit, budget, budget_used) = bounds;
        Self {
            noun,
            missing_detail: None,
            shown,
            total: shown + truncation.omitted_results,
            at_least: truncation.omitted_is_lower_bound,
            reason: truncation.reason.map(TruncationReason::as_str),
            limit,
            budget,
            budget_used,
            needed: None,
        }
    }

    /// Says how many results are shown and how to get the rest, or nothing for a whole answer.
    pub(super) fn notice(&self) -> Option<String> {
        let reason = self.reason?;
        let mut text = format!(
            "showing {} of {}{} {}{} (stopped by {reason}); ",
            self.shown,
            if self.at_least { "at least " } else { "" },
            self.total,
            self.noun,
            self.missing_detail
                .map_or(String::new(), |detail| format!(", {detail}"))
        );
        text.push_str(&self.advice(reason));
        Some(text)
    }

    fn advice(&self, reason: &str) -> String {
        let bounded_by = |bound: TruncationReason| reason == bound.as_str();
        if bounded_by(TruncationReason::QueryTimeout) {
            return "raise --timeout".to_owned();
        }
        if !bounded_by(TruncationReason::Limit) && !bounded_by(TruncationReason::Budget) {
            return "narrow the query".to_owned();
        }
        let budget = self.budget_for_all();
        if self.total > MAX_LIMIT || budget.is_some_and(|bytes| bytes > MAX_BUDGET_BYTES) {
            return "narrow the query".to_owned();
        }
        // Without the size of the missing detail the bytes needed cannot be estimated.
        if !self.at_least
            && self.missing_detail.is_none()
            && let Some(budget) = budget
        {
            let mut flags = "use".to_owned();
            if self.total > self.limit {
                let _ = write!(flags, " --limit {}", self.total);
            }
            if budget > self.budget {
                let _ = write!(flags, " --budget {budget}");
            }
            if flags != "use" {
                return flags;
            }
        }
        if bounded_by(TruncationReason::Limit) {
            format!("raise --limit above {}", self.limit)
        } else {
            format!("raise --budget above {}", self.budget)
        }
    }

    /// Estimated bytes for every result plus a margin, by default from the average of those shown.
    fn budget_for_all(&self) -> Option<usize> {
        let estimate = match self.needed {
            Some(needed) => needed,
            None => self
                .budget_used
                .checked_mul(self.total)?
                .checked_div(self.shown)?,
        };
        Some((estimate + estimate / 4).next_multiple_of(1_024))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(reason: Option<&'static str>) -> Cut {
        Cut {
            noun: "calls",
            missing_detail: None,
            shown: 7,
            total: 50,
            at_least: false,
            reason,
            limit: 50,
            budget: 4_000,
            budget_used: 3_900,
            needed: None,
        }
    }

    #[test]
    fn a_whole_answer_has_no_notice() {
        assert_eq!(cut(None).notice(), None);
    }

    #[test]
    fn a_known_total_suggests_flags_that_fit_it() {
        assert_eq!(
            cut(Some("budget")).notice().as_deref(),
            Some("showing 7 of 50 calls (stopped by budget); use --budget 35840")
        );
        let limited = Cut {
            limit: 7,
            budget: 65_536,
            ..cut(Some("limit"))
        };
        assert_eq!(
            limited.notice().as_deref(),
            Some("showing 7 of 50 calls (stopped by limit); use --limit 50")
        );
    }

    #[test]
    fn an_unknown_total_or_an_unreachable_budget_is_not_given_a_number() {
        let open = Cut {
            at_least: true,
            ..cut(Some("budget"))
        };
        assert_eq!(
            open.notice().as_deref(),
            Some("showing 7 of at least 50 calls (stopped by budget); raise --budget above 4000")
        );
        let none_fit = Cut {
            shown: 0,
            budget_used: 0,
            ..cut(Some("budget"))
        };
        assert_eq!(
            none_fit.notice().as_deref(),
            Some("showing 0 of 50 calls (stopped by budget); raise --budget above 4000")
        );
        let huge = Cut {
            total: 9_000,
            limit: 10_000,
            ..cut(Some("budget"))
        };
        assert!(
            huge.notice()
                .is_some_and(|text| text.ends_with("narrow the query"))
        );
    }
}
