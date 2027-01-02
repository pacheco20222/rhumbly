use super::{
    Output, changed_files, escaped,
    notice::{Cut, Notices},
    plural,
    search::{BudgetFields, SkippedFields, SnapshotFields, TruncationFields},
    symbols::{CoverageCount, ResultFields},
};
use rhumbly_core::{Certainty, Language, SymbolKind};
use rhumbly_search::implementations::{
    Implementation, ImplementationReport, ImplementationRequest, split_directory,
};
use serde::Serialize;
use std::{collections::BTreeMap, fmt::Write as _, io::Write};

impl<W: Write> Output<W> {
    pub(crate) fn implementations(
        &mut self,
        request: &ImplementationRequest,
        report: &ImplementationReport,
    ) -> anyhow::Result<()> {
        let fields = Fields {
            snapshot: SnapshotFields {
                generation: report.generation,
                revision: report.revision.as_ref(),
                freshness: report.freshness,
                verification: "examined_candidates",
            },
            query: QueryFields {
                name: &request.query,
                depth: request.depth,
            },
            resolution: report.resolution.as_str(),
            targets: report.targets.iter().map(ResultFields::from).collect(),
            results: report
                .results
                .iter()
                .map(|result| ImplementationFields {
                    depth: result.depth,
                    definition: ResultFields::from(&result.definition),
                })
                .collect(),
            truncation: TruncationFields {
                truncated: report.truncation.reason.is_some(),
                reason: report.truncation.reason.map(|reason| reason.as_str()),
                omitted_results: report.truncation.omitted_results,
                omitted_is_lower_bound: report.truncation.omitted_is_lower_bound,
            },
            coverage: report
                .coverage
                .iter()
                .map(|(lang, counts)| (lang.as_str(), CoverageCount::from(counts)))
                .collect(),
            budget: BudgetFields {
                unit: "bytes",
                limit: request.budget_bytes,
                used: report.budget_used,
            },
            skipped: SkippedFields::from(&report.skipped),
        };
        let compact = compact(report);
        let cut = Cut::from_truncation(
            "implementations",
            report.results.len(),
            &report.truncation,
            (request.limit, request.budget_bytes, report.budget_used),
        );
        let mut notices = Notices::from(cut.notice()).with(report.worktree_notice.clone());
        let go_interface = report.targets.iter().any(|hit| {
            hit.language == Language::Go
                && matches!(hit.kind, SymbolKind::Interface | SymbolKind::Method)
        });
        if go_interface {
            notices.push(
                "Go implicit interface implementations are not resolved; no result here does not mean there is no implementation"
                    .to_owned(),
            );
        }
        if report.targets.is_empty()
            && !request.query.starts_with('@')
            && report.freshness != rhumbly_core::Freshness::Stale
            && report.truncation.reason.is_none()
            && report.truncation.omitted_results == 0
            && report.skipped.invalid_index_entries == 0
        {
            notices.push(super::notice::unknown_name(
                &request.query,
                " that can be implemented or overridden",
                None,
                None,
            ));
        }
        self.emit_with(
            "rhumbly.implementations.v1",
            &notices,
            fields,
            format_args!("{compact}"),
        )
    }
}

fn compact(report: &ImplementationReport) -> String {
    let mut text = String::new();
    write_sections(&mut text, &report.results);
    if matches!(report.resolution.as_str(), "ambiguous" | "incomplete") {
        for hit in &report.targets {
            let _ = writeln!(
                text,
                "target {} @{}:{}",
                escaped(&hit.qualified_name),
                escaped(hit.path.as_str()),
                hit.name_range.start()
            );
        }
    }
    let _ = write!(
        text,
        "-- {} results  {}  generation {}  {}{}",
        report.results.len(),
        report.resolution.as_str(),
        report.generation,
        report.freshness.as_str(),
        super::coverage_note(
            &report.coverage,
            &report.targets.iter().map(|hit| hit.language).collect(),
            report.freshness == rhumbly_core::Freshness::Partial,
            // The report does not say whether the name is known, so its files stay named.
            true,
        )
    );
    if report.worktree_notice.is_none() {
        text.push_str(&changed_files(&report.skipped));
    }
    if let Some(reason) = report.truncation.reason {
        let _ = write!(text, " (truncated: {})", reason.as_str());
    }
    text
}

struct Section<'a> {
    depth: usize,
    kind: SymbolKind,
    certainty: Certainty,
    count: usize,
    dirs: Vec<DirGroup<'a>>,
    dir_index: BTreeMap<Option<&'a str>, usize>,
}

struct DirGroup<'a> {
    dir: Option<&'a str>,
    rows: Vec<(&'a str, u64, &'a str)>,
}

fn group_sections(results: &[Implementation]) -> Vec<Section<'_>> {
    let mut sections: Vec<Section<'_>> = Vec::new();
    let mut section_index: BTreeMap<(usize, &'static str, Certainty), usize> = BTreeMap::new();
    for result in results {
        let hit = &result.definition;
        let key = (result.depth, hit.kind.as_str(), hit.provenance.certainty);
        let idx = *section_index.entry(key).or_insert_with(|| {
            let idx = sections.len();
            sections.push(Section {
                depth: result.depth,
                kind: hit.kind,
                certainty: hit.provenance.certainty,
                count: 0,
                dirs: Vec::new(),
                dir_index: BTreeMap::new(),
            });
            idx
        });
        let section = &mut sections[idx];
        section.count += 1;
        let (dir, file) = split_directory(hit.path.as_str());
        let dir_idx = *section.dir_index.entry(dir).or_insert_with(|| {
            let idx = section.dirs.len();
            section.dirs.push(DirGroup {
                dir,
                rows: Vec::new(),
            });
            idx
        });
        section.dirs[dir_idx]
            .rows
            .push((file, hit.line, hit.qualified_name.as_str()));
    }
    sections
}

fn write_sections(text: &mut String, results: &[Implementation]) {
    for section in group_sections(results) {
        let _ = writeln!(
            text,
            "{} {} at depth {}  {}",
            section.count,
            plural(
                section.count,
                section.kind.as_str(),
                section.kind.plural_str()
            ),
            section.depth,
            section.certainty.as_str(),
        );
        for group in section.dirs {
            match group.dir {
                Some(dir) => {
                    let _ = writeln!(text, "{}/", escaped(dir));
                }
                None => text.push_str("(root)\n"),
            }
            for (file, line, name) in group.rows {
                let _ = writeln!(text, "  {}:{line} {}", escaped(file), escaped(name));
            }
        }
    }
}

#[derive(Serialize)]
struct Fields<'a> {
    snapshot: SnapshotFields<'a>,
    query: QueryFields<'a>,
    resolution: &'static str,
    targets: Vec<ResultFields<'a>>,
    results: Vec<ImplementationFields<'a>>,
    truncation: TruncationFields,
    coverage: BTreeMap<&'static str, CoverageCount>,
    budget: BudgetFields,
    skipped: SkippedFields<'a>,
}

#[derive(Serialize)]
struct QueryFields<'a> {
    name: &'a str,
    depth: usize,
}

#[derive(Serialize)]
struct ImplementationFields<'a> {
    depth: usize,
    #[serde(flatten)]
    definition: ResultFields<'a>,
}

#[cfg(test)]
mod tests_budget;
