//! Exact output budgets are applied where the final serialization is known.

use super::{
    ContextSelection, OUTPUT_OMISSION_LIMIT, Output, compact_context, expand::ExpandFields,
    fields::ContextFields,
};
use crate::output::{Envelope, OutputFormat, notice::Notices};
use rhumbly_context::{
    ContextError, ContextReport, ExpandReport, Handle, OMISSION_LIMIT, Omission, OmissionReason,
    Tokenizer, count_code_tokens, item_cost,
};
use serde::Serialize;
use std::io::Write;

#[derive(Serialize)]
struct Usage {
    tokenizer: &'static str,
    tokens_used: usize,
    token_budget: usize,
    exact_token_guarantee: bool,
    bytes_used: usize,
}

#[derive(Serialize)]
struct WithUsage<'a, T> {
    #[serde(flatten)]
    fields: T,
    usage: &'a Usage,
}

impl<W: Write> Output<W> {
    pub(super) fn context_bytes(
        &mut self,
        limit: usize,
        report: &ContextReport,
    ) -> anyhow::Result<()> {
        let mut selection = ContextSelection::full(report);
        let render =
            |selection: &ContextSelection<'_>| self.render_context_bytes(limit, report, selection);
        if let Some(output) = render(&selection)?
            && output.len() <= limit
        {
            return self.write_tokens(&output);
        }

        selection.include_channels = false;
        selection.include_task_terms = false;
        selection.include_diagnostics = false;
        if let Some(output) = render(&selection)?
            && output.len() <= limit
        {
            return self.write_tokens(&output);
        }

        selection.omissions = &[];
        let (kept, _) = fit_bytes_prefix(report.items.len(), limit, |length| {
            selection.keep_prefix(report, length);
            render(&selection)
        })?;
        selection.keep_prefix(report, kept);
        let omissions = budget_omissions(report, kept);
        let (_, output) = fit_bytes_prefix(omissions.len(), limit, |length| {
            selection.omissions = &omissions[..length];
            render(&selection)
        })?;
        self.write_tokens(&output)
    }

    pub(super) fn context_tokens(
        &mut self,
        bytes: usize,
        report: &ContextReport,
        limit: usize,
    ) -> anyhow::Result<()> {
        let notices = Notices::from(report.worktree_notice.clone());
        let render = |selection: &ContextSelection<'_>| {
            self.render_tokens(
                "rhumbly.context.v1",
                &notices,
                ContextFields::new(bytes, report, selection),
                || compact_context(report, selection),
                limit,
            )
        };
        let mut selection = ContextSelection::full(report);
        if let Some(output) = render(&selection)? {
            return self.write_tokens(&output);
        }

        selection.omissions = &[];
        selection.include_channels = false;
        selection.include_task_terms = false;
        selection.include_diagnostics = false;
        let (kept, _) = fit_prefix(report.items.len(), limit, |length| {
            selection.keep_prefix(report, length);
            render(&selection)
        })?;
        selection.keep_prefix(report, kept);
        let omissions = budget_omissions(report, kept);
        let (_, output) = fit_prefix(omissions.len(), limit, |length| {
            selection.omissions = &omissions[..length];
            render(&selection)
        })?;
        self.write_tokens(&output)
    }

    pub(super) fn expand_tokens(
        &mut self,
        bytes: usize,
        report: &ExpandReport,
        limit: usize,
    ) -> anyhow::Result<()> {
        let notices = Notices::from(report.worktree_notice.clone());
        let render = |length| {
            let fields = ExpandFields::new(bytes, report).prefix(length);
            self.render_tokens(
                "rhumbly.expand.v1",
                &notices,
                &fields,
                || fields.compact(),
                limit,
            )
        };
        let output = match render(report.text.len())? {
            Some(output) => output,
            None => {
                let (_, output) =
                    fit_prefix(report.text.len().saturating_sub(1), limit, |length| {
                        render(report.text.floor_char_boundary(length))
                    })?;
                output
            }
        };
        self.write_tokens(&output)
    }

    fn render_tokens(
        &self,
        schema: &'static str,
        notices: &Notices,
        fields: impl Serialize,
        compact: impl FnOnce() -> String,
        limit: usize,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let compact =
            matches!(self.format, OutputFormat::Compact).then(|| format!("{notices}{}", compact()));
        let mut usage = Usage {
            tokenizer: Tokenizer::RhumblyCodeV1.as_str(),
            tokens_used: 0,
            token_budget: limit,
            exact_token_guarantee: true,
            bytes_used: 0,
        };
        // Usage numbers are standalone digit runs. Their widths affect only the byte count.
        loop {
            let mut output = match &compact {
                Some(text) => compact_usage(text, &usage),
                None => self.json_with_usage(schema, notices, &fields, &usage)?,
            };
            output.push(b'\n');
            let tokens = count_code_tokens(&output);
            if tokens > limit {
                return Ok(None);
            }
            if usage.tokens_used == tokens && usage.bytes_used == output.len() {
                return Ok(Some(output));
            }
            usage.tokens_used = tokens;
            usage.bytes_used = output.len();
        }
    }

    fn json_with_usage(
        &self,
        schema: &'static str,
        notices: &Notices,
        fields: impl Serialize,
        usage: &Usage,
    ) -> serde_json::Result<Vec<u8>> {
        let envelope = Envelope {
            schema,
            notices,
            fields: WithUsage { fields, usage },
        };
        match self.format {
            OutputFormat::Json if !self.compact_json => serde_json::to_vec_pretty(&envelope),
            _ => serde_json::to_vec(&envelope),
        }
    }

    fn render_context_bytes(
        &self,
        budget: usize,
        report: &ContextReport,
        selection: &ContextSelection<'_>,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let notices = Notices::from(report.worktree_notice.clone());
        let fields = ContextFields::new(budget, report, selection);
        let mut output = if matches!(self.format, OutputFormat::Compact) {
            format!("{notices}{}", compact_context(report, selection)).into_bytes()
        } else {
            let envelope = Envelope {
                schema: "rhumbly.context.v1",
                notices: &notices,
                fields,
            };
            match self.format {
                OutputFormat::Json if !self.compact_json => serde_json::to_vec_pretty(&envelope)?,
                _ => serde_json::to_vec(&envelope)?,
            }
        };
        output.push(b'\n');
        Ok(Some(output))
    }

    fn write_tokens(&mut self, output: &[u8]) -> anyhow::Result<()> {
        self.writer.write_all(output)?;
        self.writer.flush()?;
        Ok(())
    }
}

impl<'a> ContextSelection<'a> {
    fn keep_prefix(&mut self, report: &'a ContextReport, length: usize) {
        self.items = &report.items[..length];
        self.bytes_used = self.items.iter().map(item_cost).sum();
        self.truncation.clone_from(&report.truncation);
        self.truncation.omitted_units += report.items.len() - length;
        let dropped = report.items.len() - length;
        if dropped == 0 {
            return;
        }
        *self
            .truncation
            .omitted_by_reason
            .entry("budget")
            .or_default() += dropped;
        let reasons = &mut self.truncation.reasons;
        if !reasons.contains(&"budget") {
            let position = usize::from(reasons.first() == Some(&"limit"));
            reasons.insert(position, "budget");
        }
        self.truncation.reason = reasons.first().copied();
    }
}

fn budget_omissions(report: &ContextReport, kept: usize) -> Vec<Omission> {
    let mut omissions = report.omissions.clone();
    omissions.extend(report.items[kept..].iter().map(|item| {
        Omission {
            path: item.path.clone(),
            byte_range: item
                .handle
                .as_deref()
                .and_then(|text| Handle::decode(text).ok())
                .map_or(item.byte_range, |handle| handle.range),
            score: item.score,
            reason: OmissionReason::Budget,
            handle: item.handle.clone(),
        }
    }));
    omissions.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.byte_range.start().cmp(&right.byte_range.start()))
    });
    omissions.truncate(OUTPUT_OMISSION_LIMIT.min(OMISSION_LIMIT));
    omissions
}

/// Retains the exact bytes of a successful probe so the final write cannot exceed the budget.
fn fit_prefix(
    maximum: usize,
    limit: usize,
    mut render: impl FnMut(usize) -> anyhow::Result<Option<Vec<u8>>>,
) -> anyhow::Result<(usize, Vec<u8>)> {
    let mut best = render(0)?.ok_or(ContextError::TokenBudgetTooSmall(limit))?;
    let (mut low, mut high) = (0, maximum);
    while low < high {
        let middle = low + (high - low).div_ceil(2);
        if let Some(output) = render(middle)? {
            low = middle;
            best = output;
        } else {
            high = middle - 1;
        }
    }
    Ok((low, best))
}

fn fit_bytes_prefix(
    maximum: usize,
    limit: usize,
    mut render: impl FnMut(usize) -> anyhow::Result<Option<Vec<u8>>>,
) -> anyhow::Result<(usize, Vec<u8>)> {
    let fits = |output: &[u8]| output.len() <= limit;
    let minimum = render(0)?;
    let minimum_size = minimum.as_ref().map_or(0, Vec::len);
    let mut best = minimum.filter(|output| fits(output)).ok_or_else(|| {
        anyhow::anyhow!(
            "complete context result needs at least {minimum_size} bytes; budget is {limit}"
        )
    })?;
    let (mut low, mut high) = (0, maximum);
    while low < high {
        let middle = low + (high - low).div_ceil(2);
        if let Some(output) = render(middle)?
            && fits(&output)
        {
            low = middle;
            best = output;
        } else {
            high = middle - 1;
        }
    }
    Ok((low, best))
}

fn compact_usage(text: &str, usage: &Usage) -> Vec<u8> {
    format!(
        "{text}\n-- usage tokenizer={} tokens_used={} token_budget={} exact_token_guarantee={} bytes_used={}",
        usage.tokenizer, usage.tokens_used, usage.token_budget, usage.exact_token_guarantee, usage.bytes_used
    )
    .into_bytes()
}
