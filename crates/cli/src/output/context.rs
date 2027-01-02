use super::{Output, escaped, escaped_snippet};
use rhumbly_context::{ContextItem, ContextReport, ContextRequest, ExpandReport, Omission};
use rhumbly_core::Freshness;
use std::{fmt::Write as _, io::Write};

/// Prefix of every source text line in compact output. Compact output is for reading; use json
/// or jsonl for machines.
const TEXT_MARKER: &str = "  | ";
pub(super) const OUTPUT_OMISSION_LIMIT: usize = 20;

mod expand;
mod fields;
#[cfg(test)]
mod tests;
mod tokens;

impl<W: Write> Output<W> {
    pub(crate) fn context(
        &mut self,
        request: &ContextRequest,
        report: &ContextReport,
        token_budget: Option<usize>,
    ) -> anyhow::Result<()> {
        if let Some(limit) = token_budget {
            return self.context_tokens(request.budget_bytes, report, limit);
        }
        self.context_bytes(request.budget_bytes, report)
    }

    pub(crate) fn expand(
        &mut self,
        budget: usize,
        report: &ExpandReport,
        token_budget: Option<usize>,
    ) -> anyhow::Result<()> {
        if let Some(limit) = token_budget {
            return self.expand_tokens(budget, report, limit);
        }
        let fields = expand::ExpandFields::new(budget, report);
        let compact = fields.compact();
        self.emit_with(
            "rhumbly.expand.v1",
            &super::Notices::from(report.worktree_notice.clone()),
            fields,
            format_args!("{compact}"),
        )
    }
}

struct ContextSelection<'a> {
    items: &'a [ContextItem],
    omissions: &'a [Omission],
    include_channels: bool,
    include_task_terms: bool,
    include_diagnostics: bool,
    truncation: rhumbly_context::ContextTruncation,
    bytes_used: usize,
}

impl<'a> ContextSelection<'a> {
    fn full(report: &'a ContextReport) -> Self {
        Self {
            items: &report.items,
            omissions: &report.omissions[..report.omissions.len().min(OUTPUT_OMISSION_LIMIT)],
            include_channels: true,
            include_task_terms: true,
            include_diagnostics: true,
            truncation: report.truncation.clone(),
            bytes_used: report.budget_used,
        }
    }
}

fn compact_context(report: &ContextReport, selection: &ContextSelection<'_>) -> String {
    let mut text = String::new();
    for item in selection.items {
        compact_item(&mut text, item);
    }
    for omission in selection.omissions {
        compact_omission(&mut text, omission);
    }
    let _ = write!(
        text,
        "-- {} items, {} omitted",
        selection.items.len(),
        selection.truncation.omitted_units
    );
    if let Some(reason) = selection.truncation.reason {
        let _ = write!(text, " (truncated: {reason})");
    }
    for (reason, count) in &selection.truncation.omitted_by_reason {
        let _ = write!(text, " {reason}={count}");
    }
    let _ = write!(text, " generation {}", report.generation);
    if report.freshness == Freshness::Stale {
        text.push_str(" stale");
    } else if report.freshness == Freshness::Partial {
        let _ = write!(text, " partial: {}", report.partial_reasons.join(", "));
    }
    text
}

fn compact_item(text: &mut String, item: &ContextItem) {
    let label = item.symbol.as_ref().map_or_else(
        || item.unit_kind.as_str().to_owned(),
        |symbol| {
            format!(
                "{} {}",
                symbol.kind.as_str(),
                escaped(&symbol.qualified_name)
            )
        },
    );
    let _ = writeln!(
        text,
        "## {} {}:{} {label} [{}] score {}",
        item.rank,
        escaped(item.path.as_str()),
        item.line,
        item.view.as_str(),
        item.score
    );
    let evidence: Vec<String> = item.evidence.iter().map(compact_evidence).collect();
    let _ = writeln!(text, "evidence: {}", evidence.join("; "));
    let _ = writeln!(text, "handle: {}", item.handle.as_deref().unwrap_or("none"));
    let _ = writeln!(text, "{}", quoted_text(&item.text));
}

/// Source text with every line escaped and prefixed by [`TEXT_MARKER`], so a source line can
/// never pass for a structural line (`## `, `evidence: `, `handle: `, `~ `, `-- `).
fn quoted_text(text: &str) -> String {
    text.split('\n')
        .map(|line| format!("{TEXT_MARKER}{}", escaped_snippet(line)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn compact_evidence(entry: &rhumbly_context::Evidence) -> String {
    let subject = match (&entry.term, &entry.via) {
        (Some(term), _) => format!("\"{}\"", escaped(term)),
        (None, Some(via)) => format!("via {}", escaped(via)),
        (None, None) => String::new(),
    };
    format!(
        "{} {} {}",
        entry.channel.as_str(),
        subject,
        entry.certainty.as_str()
    )
}

fn compact_omission(text: &mut String, omission: &Omission) {
    let _ = writeln!(
        text,
        "~ {} {}..{} score {} {} {}",
        escaped(omission.path.as_str()),
        omission.byte_range.start(),
        omission.byte_range.end(),
        omission.score,
        omission.reason.as_str(),
        omission.handle.as_deref().unwrap_or("none")
    );
}
