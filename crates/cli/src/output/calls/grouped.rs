//! Grouped compact rendering for `rhumbly callers`, `rhumbly callees` and `rhumbly refs` (FR-04, FR-11).

mod callees;
mod name_matches;
mod section;

use super::super::escaped;
use rhumbly_core::Certainty;
use rhumbly_search::{
    calls::{CallReport, CallResults, CallSite, CallerGroup, CandidateTarget, shown_resolver},
    impact::test_path,
};
use section::{
    CallEntry, RenderOptions, Section, SiteKey, dominant_key, format_target, render_split_section,
    site_key,
};
use std::{
    collections::HashSet,
    fmt::{self, Formatter},
};

type Evidence<'a> = (Certainty, &'static str, &'a str);

const DEPTH_NOTE: &str =
    "note: a row at depth 2 or more is only as certain as the row it continues";

/// Renders grouped compact output for `rhumbly refs`.
pub(super) fn refs(
    out: &mut Formatter<'_>,
    sites: &[CallSite],
    snippet: bool,
) -> Result<usize, fmt::Error> {
    if sites.is_empty() {
        return Ok(0);
    }
    let mut prod = Section::<(Option<&str>, Certainty)>::default();
    let mut tests = Section::<(Option<&str>, Certainty)>::default();
    for site in sites {
        let caller = site
            .enclosing
            .as_ref()
            .map(|enclosing| enclosing.qualified_name.as_str());
        let section = if test_path(&site.path) {
            &mut tests
        } else {
            &mut prod
        };
        section.push(
            site.path.as_str(),
            (caller, site.provenance.certainty),
            caller,
            None,
            None,
            CallEntry::from_site(site),
        );
    }
    if let Some(dominant) = dominant_key(
        prod.files
            .iter()
            .chain(&tests.files)
            .flat_map(|file| &file.rows)
            .map(|row| (row.key.1, row.calls.len())),
    ) {
        render_split_section(out, &prod, &tests, dominant.as_str(), snippet, |key| {
            (key.1 != dominant).then(|| key.1.as_str().to_owned())
        })?;
    }
    Ok(sites.len())
}

/// Renders grouped compact output for `rhumbly callers`.
pub(super) fn callers(
    out: &mut Formatter<'_>,
    report: &CallReport,
    requested_depth: usize,
    all_candidates: bool,
    snippet: bool,
) -> Result<usize, fmt::Error> {
    let CallResults::Callers(groups) = &report.results else {
        return Ok(0);
    };
    let total: usize = groups.iter().map(|group| group.links.len()).sum();
    if total == 0 {
        return Ok(0);
    }
    let max_depth = groups
        .iter()
        .flat_map(|group| &group.links)
        .map(|link| link.depth)
        .max()
        .unwrap_or(1);
    let show_depth = requested_depth > 1 || max_depth > 1;
    let options = RenderOptions {
        show_target: report.roots.len() > 1 || show_depth,
        show_depth,
        all_candidates,
        snippet,
    };
    let resolved_sites = collect_resolved_sites(groups);
    let name_matches = name_matches::collect(&report.roots, groups, &resolved_sites, options);
    let has_deep_link = groups
        .iter()
        .flat_map(|group| &group.links)
        .any(|link| link.target.resolution != "name_match" && link.depth >= 2);
    if has_deep_link && !name_matches.is_empty() {
        writeln!(out, "{DEPTH_NOTE}")?;
    }
    render_links_section(out, groups, options)?;
    name_matches.render(out, options.snippet)?;
    Ok(total)
}

/// Renders grouped compact output for `rhumbly callees`.
pub(super) fn callees(
    out: &mut Formatter<'_>,
    report: &CallReport,
    all_candidates: bool,
    snippet: bool,
) -> Result<usize, fmt::Error> {
    callees::render(out, report, all_candidates, snippet)
}

fn collect_resolved_sites<'a>(groups: &'a [CallerGroup]) -> HashSet<SiteKey<'a>> {
    groups
        .iter()
        .flat_map(|group| &group.links)
        .filter(|link| link.target.resolution != "name_match")
        .map(|link| site_key(&link.site))
        .collect()
}

fn render_links_section(
    out: &mut Formatter<'_>,
    groups: &[CallerGroup],
    options: RenderOptions,
) -> fmt::Result {
    type Key<'a> = (
        Option<&'a str>,
        (&'a str, u64, &'a str),
        Evidence<'a>,
        usize,
    );
    let mut prod = Section::<Key<'_>>::default();
    let mut tests = Section::<Key<'_>>::default();
    for group in groups {
        let caller = group.caller.as_ref().map(|hit| hit.qualified_name.as_str());
        for link in &group.links {
            if link.target.resolution == "name_match" {
                continue;
            }
            let tdef = &link.target.definition;
            let key = (
                caller,
                (tdef.path.as_str(), tdef.line, tdef.qualified_name.as_str()),
                evidence(&link.target),
                link.depth,
            );
            let section = if test_path(&link.site.path) {
                &mut tests
            } else {
                &mut prod
            };
            section.push(
                link.site.path.as_str(),
                key,
                caller,
                (options.show_target || !link.other_targets.is_empty()).then(|| {
                    let overloads = link.other_targets.len() + 1;
                    let note = if overloads > 1 {
                        format!(" ({overloads} overloads)")
                    } else {
                        String::new()
                    };
                    format!(" -> {}{note}", format_target(tdef))
                }),
                options.show_depth.then_some(link.depth),
                CallEntry::from_site(&link.site),
            );
        }
    }
    let Some(dominant) = dominant_key(
        prod.files
            .iter()
            .chain(&tests.files)
            .flat_map(|file| &file.rows)
            .map(|row| (row.key.2, row.calls.len())),
    ) else {
        return Ok(());
    };
    let heading_evidence = format_evidence(dominant);
    render_split_section(
        out,
        &prod,
        &tests,
        &heading_evidence,
        options.snippet,
        |key| (key.2 != dominant).then(|| format_evidence(key.2)),
    )
}

fn evidence(target: &CandidateTarget) -> Evidence<'_> {
    (target.certainty, target.resolution, shown_resolver(target))
}

fn format_evidence((certainty, resolution, resolver): Evidence<'_>) -> String {
    let resolver = escaped(resolver);
    let space = if resolver.is_empty() { "" } else { " " };
    format!("{} {resolution}{space}{resolver}", certainty.as_str())
}
