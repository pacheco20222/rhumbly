//! Grouped compact rendering for name-only (`name_match`) caller results.

use super::section::{
    CallEntry, DefId, RenderOptions, Section, SiteKey, def_id, format_target, plural, render_files,
    site_key, write_tests_heading,
};
use rhumbly_search::{
    calls::{CANDIDATE_SAMPLE, CallerGroup, DefinitionCount},
    impact::test_path,
    symbols::SymbolHit,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fmt::{self, Formatter},
};

type RowKey<'a> = (Option<&'a str>, usize, String);

pub(super) struct NameMatches<'a> {
    prod: Section<'a, RowKey<'a>>,
    tests: Section<'a, RowKey<'a>>,
    ambiguity: Option<DefinitionCount>,
}

impl NameMatches<'_> {
    pub(super) fn is_empty(&self) -> bool {
        self.prod.is_empty() && self.tests.is_empty()
    }

    pub(super) fn render(&self, out: &mut Formatter<'_>, snippet: bool) -> fmt::Result {
        if self.is_empty() {
            return Ok(());
        }
        let total_calls = self.prod.call_count() + self.tests.call_count();
        let total_files = self.prod.file_count() + self.tests.file_count();
        let amb_suffix = self.ambiguity.map(format_ambiguity).unwrap_or_default();
        writeln!(
            out,
            "name only, not links: {total_calls} {} in {total_files} {}{amb_suffix}",
            plural(total_calls, "call", "calls"),
            plural(total_files, "file", "files"),
        )?;
        render_files(out, &self.prod, snippet, |_| None)?;
        if !self.tests.is_empty() {
            write_tests_heading(out, self.tests.call_count(), self.tests.file_count(), None)?;
            render_files(out, &self.tests, snippet, |_| None)?;
        }
        Ok(())
    }
}

pub(super) fn collect<'a>(
    roots: &'a [SymbolHit],
    groups: &'a [CallerGroup],
    resolved_sites: &HashSet<SiteKey<'a>>,
    options: RenderOptions,
) -> NameMatches<'a> {
    let mut prod = Section::<RowKey<'a>>::default();
    let mut tests = Section::<RowKey<'a>>::default();
    let mut shared: Option<Option<DefinitionCount>> = None;
    let mut note = |amb: DefinitionCount| match shared {
        None => shared = Some(Some(amb)),
        Some(Some(prev)) if prev.count == amb.count && prev.at_least == amb.at_least => {}
        _ => shared = Some(None),
    };
    if options.all_candidates {
        collect_all(groups, options.show_depth, &mut prod, &mut tests, &mut note);
    } else {
        let rows = build_collapsed_rows(groups, resolved_sites, &mut note);
        push_collapsed(rows, roots, options.show_depth, &mut prod, &mut tests);
    }
    NameMatches {
        prod,
        tests,
        ambiguity: shared.flatten(),
    }
}

fn collect_all<'a>(
    groups: &'a [CallerGroup],
    show_depth: bool,
    prod: &mut Section<'a, RowKey<'a>>,
    tests: &mut Section<'a, RowKey<'a>>,
    note_ambiguity: &mut impl FnMut(DefinitionCount),
) {
    for group in groups {
        let caller = group.caller.as_ref().map(|hit| hit.qualified_name.as_str());
        for link in &group.links {
            if link.target.resolution != "name_match" {
                continue;
            }
            note_ambiguity(link.ambiguity);
            let mut suffix = format!(" candidate: {}", format_target(&link.target.definition));
            for other in &link.other_targets {
                suffix.push_str(", ");
                suffix.push_str(&format_target(&other.definition));
            }
            let section = if test_path(&link.site.path) {
                &mut *tests
            } else {
                &mut *prod
            };
            section.push(
                link.site.path.as_str(),
                (caller, link.depth, suffix.clone()),
                caller,
                Some(suffix),
                show_depth.then_some(link.depth),
                CallEntry::from_site(&link.site),
            );
        }
    }
}

struct CollapsedRow<'a> {
    path: &'a str,
    is_test: bool,
    caller: Option<&'a str>,
    depth: usize,
    callee_name: &'a str,
    sites: Vec<CallEntry<'a>>,
    seen_sites: HashSet<SiteKey<'a>>,
    targets: Vec<&'a SymbolHit>,
    seen_targets: BTreeSet<DefId<'a>>,
}

/// Names the candidates of a row once one of them is not a queried definition. Otherwise the
/// queried definitions, printed first, are the candidates.
fn push_collapsed<'a>(
    rows: Vec<CollapsedRow<'a>>,
    roots: &'a [SymbolHit],
    show_depth: bool,
    prod: &mut Section<'a, RowKey<'a>>,
    tests: &mut Section<'a, RowKey<'a>>,
) {
    let queried: BTreeSet<DefId<'a>> = roots.iter().map(def_id).collect();
    for row in rows {
        let suffix = (!row.seen_targets.is_subset(&queried))
            .then(|| format!(" candidates: {}", format_candidate_sample(&row.targets)));
        let section = if row.is_test { &mut *tests } else { &mut *prod };
        let key = (row.caller, row.depth, row.callee_name.to_owned());
        for call in row.sites {
            section.push(
                row.path,
                key.clone(),
                row.caller,
                suffix.clone(),
                show_depth.then_some(row.depth),
                call,
            );
        }
    }
}

/// The smallest depth at which each name-only call was reached. The call is listed only there.
fn first_depths<'a>(groups: &'a [CallerGroup]) -> BTreeMap<SiteKey<'a>, usize> {
    let mut depths = BTreeMap::new();
    for link in groups.iter().flat_map(|group| &group.links) {
        if link.target.resolution == "name_match" {
            depths
                .entry(site_key(&link.site))
                .and_modify(|depth: &mut usize| *depth = link.depth.min(*depth))
                .or_insert(link.depth);
        }
    }
    depths
}

fn build_collapsed_rows<'a>(
    groups: &'a [CallerGroup],
    resolved_sites: &HashSet<SiteKey<'a>>,
    note_ambiguity: &mut impl FnMut(DefinitionCount),
) -> Vec<CollapsedRow<'a>> {
    let depths = first_depths(groups);
    let mut rows: Vec<CollapsedRow<'a>> = Vec::new();
    let mut index: BTreeMap<(&'a str, Option<&'a str>, usize, &'a str), usize> = BTreeMap::new();
    for group in groups {
        let caller = group.caller.as_ref().map(|hit| hit.qualified_name.as_str());
        for link in &group.links {
            if link.target.resolution != "name_match" {
                continue;
            }
            let skey = site_key(&link.site);
            if resolved_sites.contains(&skey) {
                continue;
            }
            note_ambiguity(link.ambiguity);
            let depth = depths.get(&skey).copied().unwrap_or(link.depth);
            let rkey = (
                link.site.path.as_str(),
                caller,
                depth,
                link.site.name.as_str(),
            );
            let idx = *index.entry(rkey).or_insert_with(|| {
                let idx = rows.len();
                rows.push(CollapsedRow {
                    path: link.site.path.as_str(),
                    is_test: test_path(&link.site.path),
                    caller,
                    depth,
                    callee_name: link.site.name.as_str(),
                    sites: Vec::new(),
                    seen_sites: HashSet::new(),
                    targets: Vec::new(),
                    seen_targets: BTreeSet::new(),
                });
                idx
            });
            let row = &mut rows[idx];
            if row.seen_sites.insert(skey) {
                row.sites.push(CallEntry::from_site(&link.site));
            }
            for target in std::iter::once(&link.target).chain(&link.other_targets) {
                if row.seen_targets.insert(def_id(&target.definition)) {
                    row.targets.push(&target.definition);
                }
            }
        }
    }
    rows
}

fn format_candidate_sample(targets: &[&SymbolHit]) -> String {
    let sample: Vec<String> = targets
        .iter()
        .take(CANDIDATE_SAMPLE)
        .map(|hit| format_target(hit))
        .collect();
    let rest = targets.len().saturating_sub(CANDIDATE_SAMPLE);
    if rest > 0 {
        format!("{} (+{rest} more)", sample.join(", "))
    } else {
        sample.join(", ")
    }
}

fn format_ambiguity(ambiguity: DefinitionCount) -> String {
    if ambiguity.count <= 1 && !ambiguity.at_least {
        return String::new();
    }
    let prefix = if ambiguity.at_least { "at least " } else { "" };
    format!(", {prefix}{} definitions share the name", ambiguity.count)
}
