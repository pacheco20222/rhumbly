use super::{
    super::{changed_files, coverage_note, escaped, escaped_snippet},
    grouped, supplement,
};
use rhumbly_core::Freshness;
use rhumbly_search::{
    calls::{CallQuery, CallReport, CallRequest, CallResults, CallSite, CandidateTarget},
    symbols::SymbolHit,
};
use std::{
    collections::BTreeSet,
    fmt::{self, Display, Formatter},
};

/// Compact text of a report, rendered only when that format is selected.
pub(super) struct Text<'a>(
    pub(super) &'a CallRequest,
    pub(super) &'a CallReport,
    pub(super) bool,
);

impl Display for Text<'_> {
    fn fmt(&self, out: &mut Formatter<'_>) -> fmt::Result {
        let request = self.0;
        let report = self.1;
        let all_candidates = self.2;
        if !matches!(report.results, CallResults::Callees(_)) {
            for root in &report.roots {
                writeln!(out, "definition {}", definition(root))?;
            }
        }
        let count = match &report.results {
            CallResults::Refs(sites) => grouped::refs(out, sites, request.snippet)?,
            CallResults::Callers(_) => {
                let depth = match request.operation {
                    CallQuery::Callers { depth } => depth,
                    _ => 1,
                };
                grouped::callers(out, report, depth, all_candidates, request.snippet)?
            }
            CallResults::Callees(_) => {
                grouped::callees(out, report, all_candidates, request.snippet)?
            }
            CallResults::Path(path) => {
                if let Some(path) = path {
                    writeln!(out, "start {}", definition(&path.start))?;
                    for step in &path.steps {
                        writeln!(
                            out,
                            "{}  -> {}",
                            location(&step.site),
                            candidate(&step.target)
                        )?;
                    }
                }
                usize::from(path.is_some())
            }
        };
        supplement::text(out, &report.text_matches)?;
        let count = count + report.text_matches.len();
        footer(out, report, count, request.language)
    }
}

fn footer(
    out: &mut Formatter<'_>,
    report: &CallReport,
    count: usize,
    language: Option<rhumbly_core::Language>,
) -> fmt::Result {
    write!(
        out,
        "-- {count} results  generation {}  {}{}",
        report.generation,
        report.freshness.as_str(),
        call_coverage_note(
            report,
            language,
            count > 0 || report.unknown_names.is_empty()
        )
    )?;
    if report.worktree_notice.is_none() {
        out.write_str(&changed_files(&report.skipped))?;
    }
    if !report.truncation_reasons.is_empty() {
        let reasons: Vec<_> = report.truncation_reasons.iter().copied().collect();
        write!(out, "  truncated: {}", reasons.join(", "))?;
    }
    if report.frontier_unexpanded {
        out.write_str("  frontier unexpanded")?;
    }
    Ok(())
}

/// Calls link within one language, so files of the others cannot have hidden a result.
fn call_coverage_note(
    report: &CallReport,
    language: Option<rhumbly_core::Language>,
    found: bool,
) -> String {
    let asked = match language {
        Some(language) => BTreeSet::from([language]),
        None => report.roots.iter().map(|root| root.language).collect(),
    };
    coverage_note(
        &report.coverage,
        &asked,
        report.freshness == Freshness::Partial,
        found,
    )
}

fn location(site: &CallSite) -> String {
    format!(
        "{}:{}:{}: {}  {}",
        escaped(site.path.as_str()),
        site.line,
        site.column,
        escaped(&site.name),
        escaped_snippet(&site.snippet)
    )
}

pub(super) fn definition(hit: &SymbolHit) -> String {
    format!(
        "{}:{}:{} {}",
        escaped(hit.path.as_str()),
        hit.line,
        hit.column,
        escaped(&hit.qualified_name)
    )
}

fn candidate(target: &CandidateTarget) -> String {
    format!(
        "{}  {} {} {}",
        definition(&target.definition),
        target.certainty.as_str(),
        target.resolution,
        escaped(&target.resolver)
    )
}
