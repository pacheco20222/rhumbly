use super::{
    super::plural, BudgetFields, Cut, Notices, Output, ResultFields, SnapshotFields,
    TruncationFields, escaped,
};
use rhumbly_core::{Freshness, RelativePath};
use rhumbly_search::symbols::{OutlineReport, SymbolHit, outline_container};
use serde::Serialize;
use std::{fmt::Write as _, io::Write};

impl<W: Write> Output<W> {
    pub(crate) fn outline(
        &mut self,
        path: &RelativePath,
        (limit, budget): (usize, usize),
        report: &OutlineReport,
    ) -> anyhow::Result<()> {
        let compact = compact_outline(path, report);
        let cut = Cut::from_truncation(
            "definitions",
            report.results.len(),
            &report.truncation,
            (limit, budget, report.budget_used),
        );
        self.emit_with(
            "rhumbly.outline.v1",
            &Notices::from(cut.notice()).with(report.worktree_notice.clone()),
            OutlineFields {
                path,
                snapshot: SnapshotFields {
                    generation: report.generation,
                    revision: report.revision.as_ref(),
                    freshness: report.freshness,
                    verification: "examined_file",
                },
                results: report
                    .results
                    .iter()
                    .map(|hit| OutlineResultFields {
                        container: outline_container(hit),
                        symbol: ResultFields::from(hit),
                    })
                    .collect(),
                truncation: TruncationFields {
                    truncated: report.truncation.reason.is_some(),
                    omitted_results: report.truncation.omitted_results,
                    omitted_is_lower_bound: report.truncation.omitted_is_lower_bound,
                    reason: report.truncation.reason.map(|reason| reason.as_str()),
                },
                budget: BudgetFields {
                    unit: "bytes",
                    limit: budget,
                    used: report.budget_used,
                },
            },
            format_args!("{compact}"),
        )
    }
}

fn compact_outline(path: &RelativePath, report: &OutlineReport) -> String {
    let mut compact = String::new();
    if !report.results.is_empty() {
        let _ = writeln!(compact, "{}", escaped(path.as_str()));
        let mut current: Option<&str> = None;
        for hit in &report.results {
            let next = outline_container(hit);
            if next != current {
                match next {
                    Some(container) => {
                        let _ = writeln!(compact, "in {}", escaped(container));
                    }
                    None => compact.push_str("in (top level)\n"),
                }
                current = next;
            }
            write_outline_row(&mut compact, hit);
        }
        let _ = write!(
            compact,
            "-- {} {}, generation {}",
            report.results.len(),
            plural(report.results.len(), "definition", "definitions"),
            report.generation
        );
    } else {
        let _ = write!(
            compact,
            "-- 0 definitions in {}, generation {}",
            escaped(path.as_str()),
            report.generation
        );
    }
    if let Some(reason) = report.truncation.reason {
        let _ = write!(compact, " (truncated: {})", reason.as_str());
    }
    if report.worktree_notice.is_some() {
        let _ = write!(compact, " {}", report.freshness.as_str());
    } else if report.freshness == Freshness::Partial {
        let _ = write!(
            compact,
            " partial: only partly parsed ({})",
            escaped(path.as_str())
        );
    }
    compact
}

fn write_outline_row(out: &mut String, hit: &SymbolHit) {
    let _ = write!(
        out,
        "{} {} {}",
        hit.line,
        hit.kind.as_str(),
        escaped(&hit.name),
    );
    if !hit.signature.is_empty() {
        let _ = write!(out, "  {}", escaped(&hit.signature));
    }
    out.push('\n');
}

#[derive(Serialize)]
struct OutlineFields<'a> {
    path: &'a RelativePath,
    snapshot: SnapshotFields<'a>,
    results: Vec<OutlineResultFields<'a>>,
    truncation: TruncationFields,
    budget: BudgetFields,
}

#[derive(Serialize)]
struct OutlineResultFields<'a> {
    container: Option<&'a str>,
    #[serde(flatten)]
    symbol: ResultFields<'a>,
}

#[cfg(test)]
mod tests_budget;
