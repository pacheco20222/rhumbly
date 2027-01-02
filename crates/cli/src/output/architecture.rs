use super::{Output, coverage_header, escaped, notice::Notices, plural};
use rhumbly_search::architecture::{ArchitectureReport, Hub, MAX_MODULES, Module};
use std::{fmt, io::Write};

const LARGEST_LIMIT: usize = 8;
const HUB_LIMIT: usize = 5;
const CYCLE_LIMIT: usize = 3;
const CYCLE_MEMBER_LIMIT: usize = 3;
const ENTRYPOINT_LIMIT: usize = 5;

impl<W: Write> Output<W> {
    pub(crate) fn architecture(
        &mut self,
        report: &ArchitectureReport,
        full: bool,
    ) -> anyhow::Result<()> {
        let notices = Notices::from(cut(report)).with(report.worktree_notice.clone());
        let compact = if full {
            CompactFull(report).to_string()
        } else {
            CompactSummary(report).to_string()
        };
        self.emit_with(
            "rhumbly.architecture.v1",
            &notices,
            report,
            format_args!("{compact}"),
        )
    }
}

/// Modules past the limit, and every dependency on them, are absent from the whole report.
fn cut(report: &ArchitectureReport) -> Option<String> {
    let (shown, total) = (report.modules.len(), report.coverage.modules);
    if shown < total {
        let advice = if total > MAX_MODULES {
            format!("--limit shows at most {MAX_MODULES}")
        } else {
            format!("use --limit {total}")
        };
        return Some(format!(
            "showing {shown} of {total} modules, in path order; {advice}"
        ));
    }
    let reasons = &report.truncation.reasons;
    (reasons.contains("limit") || reasons.contains("edge_cap")).then(|| {
        let shown = report.edges.len();
        let advice = if shown < MAX_MODULES {
            format!("raise --limit, up to {MAX_MODULES}")
        } else {
            "a report holds no more".to_owned()
        };
        format!("showing only the first {shown} dependencies found; {advice}")
    })
}

struct CompactSummary<'a>(&'a ArchitectureReport);
struct CompactFull<'a>(&'a ArchitectureReport);

impl fmt::Display for CompactSummary<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let report = self.0;
        write_header(f, report)?;
        write_counts(f, report)?;
        write_largest(f, &report.modules)?;
        write_hubs(f, "most used", &report.fan_in)?;
        write_hubs(f, "use the most others", &report.fan_out)?;
        write_cycles(f, &report.cycles)?;
        write_entrypoints(f, &report.entrypoints)?;
        write_truncation(f, report)?;
        if !report.modules.is_empty() {
            f.write_str("\nuse --full for every module, dependency, cycle and entrypoint")?;
        }
        Ok(())
    }
}

impl fmt::Display for CompactFull<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let report = self.0;
        write_header(f, report)?;
        for module in &report.modules {
            write!(
                f,
                "\nmodule {} ({} files",
                escaped(&module.path),
                module.files
            )?;
            if module.code_files < module.files {
                write!(f, ", {} code", module.code_files)?;
            }
            f.write_str(")")?;
        }
        for edge in &report.edges {
            write!(
                f,
                "\n{} -> {} ({} inferred, {} candidate)",
                escaped(&edge.source),
                escaped(&edge.target),
                edge.inferred,
                edge.candidate
            )?;
        }
        for cycle in &report.cycles {
            write!(
                f,
                "\ncycle: {}",
                cycle
                    .iter()
                    .map(|path| escaped(path))
                    .collect::<Vec<_>>()
                    .join(", ")
            )?;
        }
        for path in &report.entrypoints {
            write!(f, "\nentrypoint: {}", escaped(path))?;
        }
        for (label, hubs) in [("fan-in", &report.fan_in), ("fan-out", &report.fan_out)] {
            for hub in hubs {
                write!(f, "\n{label}: {} ({})", escaped(&hub.path), hub.degree)?;
            }
        }
        write_truncation(f, report)
    }
}

fn write_header(f: &mut fmt::Formatter<'_>, report: &ArchitectureReport) -> fmt::Result {
    write!(
        f,
        "architecture: module ({})  generation {}  rev {}  suggested by parent directory",
        report.freshness.as_str(),
        report
            .generation
            .map_or_else(|| "-".to_owned(), |id| id.to_string()),
        super::short_revision(report.revision.as_ref())
    )?;
    if !report.partial_reasons.is_empty() {
        write!(
            f,
            "\n{}",
            coverage_header(report.freshness, &report.partial_reasons)
        )?;
    }
    Ok(())
}

fn write_counts(f: &mut fmt::Formatter<'_>, report: &ArchitectureReport) -> fmt::Result {
    let modules = report.modules.len();
    let deps = report.edges.len();
    let cycles = report.cycles.len();
    let entrypoints = report.entrypoints.len();
    let name_only = report
        .edges
        .iter()
        .filter(|edge| edge.inferred == 0)
        .count();
    let modules_prefix = if modules_cut(report) { "at least " } else { "" };
    let deps_prefix = if deps_cut(report) { "at least " } else { "" };
    write!(
        f,
        "\n{modules_prefix}{modules} {}, {deps_prefix}{deps} {}",
        plural(modules, "module", "modules"),
        plural(deps, "dependency", "dependencies"),
    )?;
    if name_only > 0 {
        write!(f, " ({name_only} by name only)")?;
    }
    // Missing dependencies can hide cycles and turn entrypoints into used modules.
    let cut = deps_cut(report);
    for (count, noun) in [
        (cycles, plural(cycles, "cycle", "cycles")),
        (
            entrypoints,
            plural(entrypoints, "entrypoint", "entrypoints"),
        ),
    ] {
        match (cut, count) {
            (true, 0) => {}
            (true, _) => write!(f, ", {count} {noun} so far")?,
            (false, _) => write!(f, ", {count} {noun}")?,
        }
    }
    Ok(())
}

fn modules_cut(report: &ArchitectureReport) -> bool {
    let reasons = &report.truncation.reasons;
    report.modules.len() < report.coverage.modules
        || reasons.contains("file_cap")
        || reasons.contains("path_cap")
        || reasons.contains("query_timeout")
}

fn deps_cut(report: &ArchitectureReport) -> bool {
    modules_cut(report)
        || report
            .truncation
            .reasons
            .iter()
            .any(|reason| !matches!(*reason, "workspace_coverage" | "verification_byte_cap"))
}

/// Modules are ranked by their source files; folders of data alone are only counted.
fn write_largest(f: &mut fmt::Formatter<'_>, modules: &[Module]) -> fmt::Result {
    let mut ranked: Vec<&Module> = modules.iter().filter(|item| item.code_files > 0).collect();
    ranked.sort_by(|left, right| {
        right
            .code_files
            .cmp(&left.code_files)
            .then_with(|| left.path.cmp(&right.path))
    });
    for (index, module) in ranked.into_iter().take(LARGEST_LIMIT).enumerate() {
        let (path, files) = (escaped(&module.path), module.code_files);
        if index == 0 {
            let noun = plural(files, "file", "files");
            write!(f, "\nlargest: {path} ({files} {noun})")?;
        } else {
            write!(f, ", {path} ({files})")?;
        }
    }
    write_without_code(f, modules)
}

fn write_without_code(f: &mut fmt::Formatter<'_>, modules: &[Module]) -> fmt::Result {
    let data = modules.iter().filter(|item| item.code_files == 0);
    let (count, files) = data.fold((0, 0), |(count, files), item| {
        (count + 1, files + item.files)
    });
    if count == 0 {
        return Ok(());
    }
    write!(
        f,
        "\nwithout code: {files} {} in {count} {}",
        plural(files, "file", "files"),
        plural(count, "module", "modules")
    )
}

fn write_hubs(f: &mut fmt::Formatter<'_>, label: &str, hubs: &[Hub]) -> fmt::Result {
    if hubs.is_empty() {
        return Ok(());
    }
    let mut ranked: Vec<&Hub> = hubs.iter().collect();
    ranked.sort_by(|left, right| {
        right
            .degree
            .cmp(&left.degree)
            .then_with(|| left.path.cmp(&right.path))
    });
    write!(f, "\n{label}: ")?;
    for (index, hub) in ranked.into_iter().take(HUB_LIMIT).enumerate() {
        if index > 0 {
            f.write_str(", ")?;
        }
        write!(f, "{} ({})", escaped(&hub.path), hub.degree)?;
    }
    Ok(())
}

fn write_joined_paths(f: &mut fmt::Formatter<'_>, paths: &[String], limit: usize) -> fmt::Result {
    for (index, path) in paths.iter().take(limit).enumerate() {
        if index > 0 {
            f.write_str(", ")?;
        }
        f.write_str(&escaped(path))?;
    }
    if paths.len() > limit {
        write!(f, ", +{} more", paths.len() - limit)?;
    }
    Ok(())
}

fn write_cycles(f: &mut fmt::Formatter<'_>, cycles: &[Vec<String>]) -> fmt::Result {
    if cycles.is_empty() {
        return Ok(());
    }
    let mut ranked: Vec<&Vec<String>> = cycles.iter().collect();
    ranked.sort_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
    for cycle in ranked.iter().take(CYCLE_LIMIT) {
        write!(f, "\ncycle of {}: ", cycle.len())?;
        write_joined_paths(f, cycle, CYCLE_MEMBER_LIMIT)?;
    }
    if ranked.len() > CYCLE_LIMIT {
        let more = ranked.len() - CYCLE_LIMIT;
        write!(f, "\n+{more} more {}", plural(more, "cycle", "cycles"))?;
    }
    Ok(())
}

fn write_entrypoints(f: &mut fmt::Formatter<'_>, entrypoints: &[String]) -> fmt::Result {
    if entrypoints.is_empty() {
        return Ok(());
    }
    f.write_str("\nentrypoints: ")?;
    write_joined_paths(f, entrypoints, ENTRYPOINT_LIMIT)
}

fn write_truncation(f: &mut fmt::Formatter<'_>, report: &ArchitectureReport) -> fmt::Result {
    if report.truncation.truncated {
        write!(
            f,
            "\ntruncated: {}",
            report
                .truncation
                .reasons
                .iter()
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        )?;
    }
    Ok(())
}
