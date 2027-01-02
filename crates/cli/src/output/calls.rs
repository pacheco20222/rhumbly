use super::{
    Output, escaped,
    notice::{Cut, Notices, unknown_name},
    traces::ObservedSection,
};
use rhumbly_search::calls::{BaseDeclarations, CallReport, CallRequest, CallResults};
use rhumbly_store::ObservationList;
use std::io::Write;

mod compact;
mod endpoints;
mod fields;
mod grouped;
mod supplement;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_callees;
#[cfg(test)]
mod tests_callees_budget;
#[cfg(test)]
mod tests_callees_flags;
#[cfg(test)]
mod tests_callees_ratio;
mod unlinked;

fn notices(request: &CallRequest, report: &CallReport) -> Notices {
    let mut notices = Notices::from(report.worktree_notice.clone());
    let (mut noun, shown) = match &report.results {
        CallResults::Refs(sites) => ("call sites", sites.len()),
        CallResults::Callers(groups) => (
            "caller links",
            groups.iter().map(|group| group.links.len()).sum(),
        ),
        CallResults::Callees(calls) => ("calls", calls.len()),
        CallResults::Path(path) => ("paths", usize::from(path.is_some())),
    };
    if report.cut_roots > 0 && report.total_results.count == 0 {
        notices.push(format!(
            "the budget does not fit every definition of `{}`, so its calls were not all checked; raise --budget above {}",
            escaped(&request.query),
            request.budget_bytes
        ));
        return notices;
    }
    if !report.text_matches.is_empty()
        || matches!(&report.results, CallResults::Refs(sites) if sites.is_empty())
    {
        noun = "results";
    }
    let shown = shown + report.text_matches.len();
    let cut = Cut {
        noun,
        missing_detail: (report.cut_targets > 0).then_some("not all with every target"),
        shown,
        total: report.total_results.count,
        at_least: report.total_results.at_least,
        reason: report.truncation_reason,
        limit: request.limit,
        budget: request.budget_bytes,
        budget_used: report.budget_used,
        needed: None,
    };
    let role = match &report.results {
        CallResults::Refs(_) => "",
        _ => " that can be called",
    };
    for name in &report.unknown_names {
        notices.push(unknown_name(
            name,
            role,
            request.language.map(rhumbly_core::Language::as_str),
            None,
        ));
    }
    for endpoint in &report.endpoints {
        notices.push(endpoints::notice(
            endpoint,
            report.truncation_reason == Some("budget"),
        ));
    }
    for notice in [
        unlinked::uncalled_type(&request.query, report),
        unlinked::notice(&report.unlinked_calls),
        unlinked::not_linked(report),
    ]
    .into_iter()
    .flatten()
    {
        notices.push(notice);
    }
    if let Some(notice) = base_declarations(&report.base_declarations) {
        notices.push(notice);
    }
    if let Some(notice) = cut.notice() {
        notices.push(notice);
    }
    notices
}

/// Points to the calls that reach a method through a base type, which callers do not link.
fn base_declarations(found: &BaseDeclarations) -> Option<String> {
    if found.names.is_empty() {
        return None;
    }
    let commands: Vec<_> = found
        .names
        .iter()
        .map(|name| format!("`rhumbly callers {}`", escaped(name)))
        .collect();
    let more = if found.more { " and possibly more" } else { "" };
    Some(format!(
        "calls through a base type are not listed and may run this method (base matched by name): {}{more}",
        commands.join(", ")
    ))
}

impl<W: Write> Output<W> {
    pub(crate) fn calls(
        &mut self,
        request: &CallRequest,
        report: &CallReport,
        observed: &ObservationList,
        all_candidates: bool,
    ) -> anyhow::Result<()> {
        let observed = ObservedSection::new(
            observed,
            request.budget_bytes.saturating_sub(report.budget_used),
        )?;
        let compact = if observed.is_empty() {
            format!("{}", compact::Text(request, report, all_candidates))
        } else {
            format!(
                "{}\n{}",
                compact::Text(request, report, all_candidates),
                observed.compact()
            )
        };
        self.emit_with(
            request.operation.schema(),
            &notices(request, report),
            fields::Fields::new(
                request,
                report,
                (!observed.is_empty()).then_some(observed),
                all_candidates,
            ),
            format_args!("{compact}"),
        )
    }
}
