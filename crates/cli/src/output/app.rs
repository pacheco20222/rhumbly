use super::{
    Output, coverage_header, escaped,
    notice::{Cut, unmatched_path},
    plural,
};
use anyhow::ensure;
use rhumbly_adapters::application::AppCategory;
use rhumbly_core::Certainty;
use rhumbly_search::{ApplicationResponse, application::ApplicationHit};
use std::{fmt, io::Write};

impl<W: Write> Output<W> {
    /// Prints as many facts as fit in the byte budget, `bounds` being the limit and that budget.
    pub(crate) fn app(
        &mut self,
        mut response: ApplicationResponse,
        describe: bool,
        bounds: (usize, usize),
    ) -> anyhow::Result<()> {
        let (limit, budget) = bounds;
        let (total, at_least) = (response.facts.len(), response.truncated);
        let mut needed = None;
        loop {
            let cut = needed.map(|needed| Cut {
                noun: "facts",
                missing_detail: None,
                shown: response.facts.len(),
                total,
                at_least,
                reason: Some("budget"),
                limit,
                budget,
                budget_used: needed,
                needed: Some(needed),
            });
            let mut encoded = self.empty_like();
            encoded.app_once(&response, describe, cut.and_then(|cut| cut.notice()))?;
            let bytes = encoded.into_writer();
            if bytes.len() <= budget {
                return self.write_encoded(&bytes);
            }
            ensure!(!response.facts.is_empty(), "app report exceeds --budget");
            needed.get_or_insert(bytes.len());
            let fitting = response.facts.len() * budget / bytes.len();
            response
                .facts
                .truncate(fitting.min(response.facts.len() - 1));
            response.truncated = true;
        }
    }

    fn app_once(
        &mut self,
        response: &ApplicationResponse,
        describe: bool,
        cut: Option<String>,
    ) -> anyhow::Result<()> {
        let mut notices = unmatched_path(response.unmatched_path.as_deref())
            .with(response.worktree_notice.clone());
        if let Some(cut) = cut {
            notices.push(cut);
        }
        self.emit_with(
            "rhumbly.app.v1",
            &notices,
            response,
            format_args!("{}", Compact { response, describe }),
        )
    }
}

struct Compact<'a> {
    response: &'a ApplicationResponse,
    describe: bool,
}

type SectionKey<'a> = (AppCategory, Certainty, &'a str);

struct Section<'a> {
    key: SectionKey<'a>,
    count: usize,
    files: Vec<FileGroup<'a>>,
}

struct FileGroup<'a> {
    path: &'a str,
    rows: Vec<Row<'a>>,
}

enum RowKind<'a> {
    RouteMethods(Vec<&'a str>),
    Named(Option<&'a str>),
}

struct Row<'a> {
    kind: RowKind<'a>,
    name: &'a str,
    handler: Option<&'a str>,
    lines: Vec<usize>,
}

impl fmt::Display for Compact<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_header(f, self.response)?;
        for section in group_sections(&self.response.facts) {
            write_section(f, &section)?;
        }
        if self.describe {
            write_describe(f, self.response)?;
        }
        Ok(())
    }
}

fn write_header(f: &mut fmt::Formatter<'_>, response: &ApplicationResponse) -> fmt::Result {
    write!(
        f,
        "app: {}  {} {}",
        coverage_header(response.freshness, &response.partial_reasons),
        response.facts.len(),
        plural(response.facts.len(), "fact", "facts"),
    )?;
    if let Some(generation) = response.generation {
        write!(f, "  generation {generation}")?;
    }
    if response.truncated {
        f.write_str("  truncated")?;
    }
    Ok(())
}

fn write_section(f: &mut fmt::Formatter<'_>, section: &Section<'_>) -> fmt::Result {
    let (category, certainty, adapter) = section.key;
    write!(
        f,
        "\n{} {} {}  {}  {}",
        section.count,
        category.as_str(),
        plural(section.count, "fact", "facts"),
        certainty.as_str(),
        escaped(adapter),
    )?;
    for file in &section.files {
        write!(f, "\n{}", escaped(file.path))?;
        for row in &file.rows {
            write_row(f, row)?;
        }
    }
    Ok(())
}

fn write_row(f: &mut fmt::Formatter<'_>, row: &Row<'_>) -> fmt::Result {
    f.write_str("\n  ")?;
    match &row.kind {
        RowKind::RouteMethods(methods) => {
            for (index, method) in methods.iter().enumerate() {
                if index > 0 {
                    f.write_str(", ")?;
                }
                f.write_str(&escaped(method))?;
            }
            if !row.name.is_empty() {
                write!(f, " {}", escaped(row.name))?;
            }
            if let Some(handler) = row.handler {
                write!(f, " -> {}", escaped(handler))?;
            }
        }
        RowKind::Named(Some(target)) => {
            write!(f, "{} -> {}", escaped(row.name), escaped(target))?;
        }
        RowKind::Named(None) => {
            f.write_str(&escaped(row.name))?;
            if let Some(handler) = row.handler {
                write!(f, " -> {}", escaped(handler))?;
            }
        }
    }
    f.write_str(" : ")?;
    for (index, line) in row.lines.iter().enumerate() {
        if index > 0 {
            f.write_str(", ")?;
        }
        write!(f, "{line}")?;
    }
    Ok(())
}

fn write_describe(f: &mut fmt::Formatter<'_>, response: &ApplicationResponse) -> fmt::Result {
    for adapter in &response.adapters {
        write!(
            f,
            "\n{}: {}",
            escaped(adapter.id),
            adapter.constructs.join(", ")
        )?;
    }
    write!(f, "\nUnsupported: {}", response.unsupported.join(", "))
}

fn group_sections(facts: &[ApplicationHit]) -> Vec<Section<'_>> {
    let mut sections: Vec<Section<'_>> = Vec::new();
    for hit in facts {
        let key = (hit.fact.category, hit.fact.certainty, hit.fact.adapter_id);
        let section = match sections.iter_mut().find(|section| section.key == key) {
            Some(section) => section,
            None => {
                sections.push(Section {
                    key,
                    count: 0,
                    files: Vec::new(),
                });
                let last = sections.len() - 1;
                &mut sections[last]
            }
        };
        section.count += 1;
        push_file_fact(&mut section.files, hit);
    }
    for section in &mut sections {
        for file in &mut section.files {
            merge_rows(&mut file.rows);
        }
    }
    sections
}

fn push_file_fact<'a>(files: &mut Vec<FileGroup<'a>>, hit: &'a ApplicationHit) {
    let path = hit.path.as_str();
    let file = match files.iter_mut().find(|file| file.path == path) {
        Some(file) => file,
        None => {
            files.push(FileGroup {
                path,
                rows: Vec::new(),
            });
            let last = files.len() - 1;
            &mut files[last]
        }
    };
    let name = hit.fact.name.as_str();
    let target = hit.fact.target.as_deref();
    let handler = hit
        .fact
        .handler
        .as_deref()
        .map(|h| h.rsplit('\\').next().unwrap_or(h));
    let is_route_method =
        hit.fact.category == AppCategory::Route && target.is_some_and(is_http_method);
    if let Some(row) = file.rows.iter_mut().find(|row| {
        row.name == name
            && row.handler == handler
            && match (&row.kind, is_route_method, target) {
                (RowKind::RouteMethods(methods), true, Some(method)) => {
                    methods.as_slice() == [method]
                }
                (RowKind::Named(existing), false, target) => *existing == target,
                _ => false,
            }
    }) {
        row.lines.push(hit.line);
    } else {
        let kind = match (is_route_method, target) {
            (true, Some(method)) => RowKind::RouteMethods(vec![method]),
            _ => RowKind::Named(target),
        };
        file.rows.push(Row {
            kind,
            name,
            handler,
            lines: vec![hit.line],
        });
    }
}

fn merge_rows(rows: &mut Vec<Row<'_>>) {
    for row in rows.iter_mut() {
        row.lines.sort_unstable();
    }
    let mut merged: Vec<Row<'_>> = Vec::with_capacity(rows.len());
    for row in rows.drain(..) {
        if let RowKind::RouteMethods(methods) = &row.kind
            && let Some(existing) = merged.iter_mut().find(|existing| {
                matches!(existing.kind, RowKind::RouteMethods(_))
                    && existing.name == row.name
                    && existing.handler == row.handler
                    && existing.lines == row.lines
            })
            && let RowKind::RouteMethods(existing_methods) = &mut existing.kind
        {
            existing_methods.extend(methods.iter().copied());
            continue;
        }
        merged.push(row);
    }
    *rows = merged;
}

fn is_http_method(target: &str) -> bool {
    matches!(
        target,
        "GET"
            | "HEAD"
            | "POST"
            | "PUT"
            | "DELETE"
            | "PATCH"
            | "OPTIONS"
            | "TRACE"
            | "CONNECT"
            | "ANY"
    )
}
