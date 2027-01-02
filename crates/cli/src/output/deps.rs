use super::{Output, OutputFormat, coverage_header, escaped};
use std::io::Write;

impl<W: Write> Output<W> {
    pub(crate) fn deps(
        &mut self,
        report: &rhumbly_search::cross_repo::CrossRepoResponse,
    ) -> anyhow::Result<()> {
        use std::fmt::Write as _;
        let mut compact = String::new();
        if matches!(self.format, OutputFormat::Compact) {
            write!(
                compact,
                "deps: {}  {} facts{}",
                coverage_header(report.freshness, &report.partial_reasons),
                report.facts.len(),
                if report.truncated { "  truncated" } else { "" }
            )?;
            for item in &report.facts {
                let fact = &item.fact;
                write!(
                    compact,
                    "\n{}:{}  bytes {}..{}  {}  {:?}  {}  {}",
                    escaped(item.path.as_str()),
                    item.line,
                    fact.byte_range.start(),
                    fact.byte_range.end(),
                    fact.extractor,
                    fact.kind,
                    escaped(&fact.name),
                    fact.certainty.as_str()
                )?;
                for field in [
                    &fact.version,
                    &fact.source,
                    &fact.local_path,
                    &fact.package,
                    &fact.contract_kind,
                    &fact.contract_id,
                ]
                .into_iter()
                .flatten()
                {
                    write!(compact, "  {}", escaped(field))?;
                }
                if let Some(group) = fact.dependency_group {
                    write!(compact, "  {}", group.as_str())?;
                }
                if let (Some(version), Some(lockfile)) =
                    (&item.resolved_version, &item.resolved_from)
                {
                    write!(
                        compact,
                        "  resolved {} from {}",
                        escaped(version),
                        escaped(lockfile.as_str())
                    )?;
                } else if let Some(certainty) = item.resolution_certainty {
                    write!(compact, "  resolution {}", certainty.as_str())?;
                }
                if let Some(target) = &item.target {
                    write!(compact, "  -> {}", escaped(target.as_str()))?;
                }
            }
        }
        self.emit_path_filtered(
            "rhumbly.deps.v1",
            report.unmatched_path.as_deref(),
            report.worktree_notice.clone(),
            report,
            format_args!("{compact}"),
        )
    }
}
