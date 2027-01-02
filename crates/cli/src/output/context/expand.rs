use super::{escaped, fields::ProvenanceFields, quoted_text};
use crate::output::search::RangeFields;
use rhumbly_context::ExpandReport;
use rhumbly_core::{Freshness, Revision};
use rhumbly_index::GenerationId;
use rhumbly_search::calls::output_len;
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct ExpandFields<'a> {
    snapshot: ExpandSnapshot<'a>,
    path: &'a str,
    byte_range: RangeFields,
    handle_range: RangeFields,
    line: u64,
    truncated: bool,
    text: &'a str,
    provenance: ProvenanceFields<'a>,
    budget: ExpandBudget,
}

#[derive(Serialize)]
struct ExpandSnapshot<'a> {
    generation: GenerationId,
    revision: Option<&'a Revision>,
    freshness: Freshness,
    verification: &'static str,
}

#[derive(Serialize)]
struct ExpandBudget {
    unit: &'static str,
    limit: usize,
    used: usize,
}

impl<'a> ExpandFields<'a> {
    pub(super) fn prefix(mut self, length: usize) -> Self {
        if length < self.text.len() {
            self.text = &self.text[..length];
            self.byte_range.end = self.byte_range.start + length as u64;
            self.budget.used = output_len(self.text);
            self.truncated = true;
        }
        self
    }

    pub(super) fn compact(&self) -> String {
        let truncated = if self.truncated { " (truncated)" } else { "" };
        format!(
            "{}:{} bytes {}..{}{truncated}\n{}",
            escaped(self.path),
            self.line,
            self.byte_range.start,
            self.byte_range.end,
            quoted_text(self.text)
        )
    }

    pub(super) fn new(budget: usize, report: &'a ExpandReport) -> Self {
        Self {
            snapshot: ExpandSnapshot {
                generation: report.generation,
                revision: report.revision.as_ref(),
                freshness: report.freshness,
                verification: "emitted_range",
            },
            path: report.path.as_str(),
            byte_range: RangeFields {
                start: report.byte_range.start(),
                end: report.byte_range.end(),
            },
            handle_range: RangeFields {
                start: report.handle_range.start(),
                end: report.handle_range.end(),
            },
            line: report.line,
            truncated: report.truncated,
            text: &report.text,
            provenance: ProvenanceFields {
                revision: report.revision.as_ref(),
                file_hash: report.file_hash.to_string(),
                extractor: "rhumbly.expand/1",
                certainty: "explicit",
            },
            budget: ExpandBudget {
                unit: "bytes",
                limit: budget,
                used: report.budget_used,
            },
        }
    }
}
