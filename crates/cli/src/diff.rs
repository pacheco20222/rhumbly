use crate::{Output, bounded};
use clap::Args;
use rhumbly_index::{GenerationId, PublishedState, read_workspace_store};
use rhumbly_store::GenerationFacts;
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Write, path::Path};

mod compare;
use compare::{FileSummary, compare_edges, compare_symbols};

pub(crate) const MAX_DIFF_LIMIT: usize = 1_000;
const DEFAULT_DIFF_LIMIT: usize = 50;
const DEFAULT_DIFF_BUDGET: usize = 16_384;
pub(crate) const MAX_DIFF_BUDGET: usize = 1_048_576;

#[derive(Args)]
pub(crate) struct DiffArgs {
    /// First generation (defaults to the previous retained generation).
    from_generation: Option<GenerationId>,
    /// Second generation (defaults to the current published generation).
    to_generation: Option<GenerationId>,
    /// Maximum entries in each change collection.
    #[arg(long, default_value_t = DEFAULT_DIFF_LIMIT, value_parser = |text: &str| bounded(text, MAX_DIFF_LIMIT))]
    limit: usize,
    /// Hard output byte budget.
    #[arg(long, default_value_t = DEFAULT_DIFF_BUDGET, value_parser = |text: &str| bounded(text, MAX_DIFF_BUDGET))]
    budget: usize,
}

impl DiffArgs {
    pub(crate) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let report = read_workspace_store(repo, |_, store| {
            let ids = store.generation_ids()?;
            let active = ids.last().copied();
            let to_id = self.to_generation.or(active);
            let from_id = self.from_generation.or_else(|| {
                let active_index =
                    active.and_then(|id| ids.iter().position(|candidate| *candidate == id));
                active_index
                    .and_then(|index| index.checked_sub(1))
                    .and_then(|index| ids.get(index).copied())
            });
            let (Some(from_id), Some(to_id)) = (from_id, to_id) else {
                return Ok(Some(json!({
                    "schema": "rhumbly.diff.v1",
                    "status": "error",
                    "reason": "diff requires two retained generations; run `rhumbly index` twice",
                })));
            };
            if from_id == to_id {
                if !ids.contains(&from_id) {
                    return Ok(Some(json!({
                        "schema": "rhumbly.diff.v1",
                        "status": "unavailable",
                        "from_generation": from_id,
                        "to_generation": to_id,
                        "unavailable_generations": [from_id],
                        "reason": "requested generation is unavailable or was garbage-collected",
                    })));
                }
                return Ok(Some(json!({
                    "schema": "rhumbly.diff.v1",
                    "status": "available",
                    "from_generation": from_id,
                    "to_generation": to_id,
                    "older_incomplete": false,
                    "older_incomplete_reasons": [],
                    "symbols": {"added": [], "removed": [], "changed": []},
                    "edges": {"added": [], "removed": []},
                    "files": {},
                    "truncated": false,
                })));
            }
            let Some((from, to)) = store.generation_pair_facts(from_id, to_id)? else {
                let retained = store.generation_ids()?;
                let unavailable = [from_id, to_id]
                    .into_iter()
                    .filter(|generation| !retained.contains(generation))
                    .collect::<Vec<_>>();
                return Ok(Some(json!({
                    "schema": "rhumbly.diff.v1",
                    "status": "unavailable",
                    "from_generation": from_id,
                    "to_generation": to_id,
                    "unavailable_generations": unavailable,
                    "reason": "requested generation is unavailable or was garbage-collected",
                })));
            };
            Ok(Some(build_report(from, to, self.limit)))
        })?;
        let fields = match report {
            PublishedState::Available { snapshot, .. } => snapshot,
            PublishedState::Unavailable(_) => {
                anyhow::bail!("no published index generation is available")
            }
            PublishedState::RootMismatch { .. } => {
                anyhow::bail!("index belongs to another workspace")
            }
        };
        anyhow::ensure!(
            fields["status"] != "error",
            "{}",
            fields["reason"]
                .as_str()
                .unwrap_or("one or both generations were unavailable")
        );
        output.diff(fields, self.budget, self.limit)
    }
}

fn build_report(from: GenerationFacts, to: GenerationFacts, limit: usize) -> Value {
    // Edges need a complete older generation; symbols often do not depend on the same bounds.
    let older_incomplete = !from.incomplete_reasons.is_empty();
    let symbols_comparable = !older_incomplete || from.symbols_comparable && to.symbols_comparable;
    let (added_symbols, removed_symbols, changed_symbols, symbol_truncated) = if symbols_comparable
    {
        compare_symbols(&from.symbols, &to.symbols, limit)
    } else {
        Default::default()
    };
    let (added_edges, removed_edges, edge_truncated) = if older_incomplete {
        Default::default()
    } else {
        compare_edges(&from.edges, &to.edges, limit)
    };
    let truncated_reasons = truncation_reasons(&to, symbol_truncated, edge_truncated);
    let mut report = json!({
        "schema": "rhumbly.diff.v1",
        "status": if older_incomplete { "incomplete" } else { "available" },
        "from_generation": from.generation.id,
        "to_generation": to.generation.id,
        "older_incomplete": older_incomplete,
        "older_incomplete_reasons": from.incomplete_reasons,
        "symbols_compared": symbols_comparable,
        "symbols": {
            "added": added_symbols,
            "removed": removed_symbols,
            "changed": changed_symbols,
        },
        "edges": {"added": added_edges, "removed": removed_edges},
        "truncated": from.truncated || to.truncated || symbol_truncated || edge_truncated,
        "truncated_reasons": truncated_reasons,
    });
    summarize_files(&mut report);
    report
}

/// Why a list is cut, apart from the reasons that make the older generation incomplete.
fn truncation_reasons(to: &GenerationFacts, symbols: bool, edges: bool) -> Vec<String> {
    let mut reasons: Vec<String> = to
        .incomplete_reasons
        .iter()
        .map(|reason| format!("newer generation: {reason}"))
        .collect();
    if symbols {
        reasons.push("symbol list cut at --limit".to_owned());
    }
    if edges {
        reasons.push("edge list cut at --limit".to_owned());
    }
    reasons
}

pub(crate) fn summarize_files(report: &mut Value) {
    let mut files = BTreeMap::<String, FileSummary>::new();
    for symbol in entries(report, "symbols", "added") {
        files
            .entry(symbol["path"].as_str().unwrap_or_default().to_owned())
            .or_default()
            .added_symbols += 1;
    }
    for symbol in entries(report, "symbols", "removed") {
        files
            .entry(symbol["path"].as_str().unwrap_or_default().to_owned())
            .or_default()
            .removed_symbols += 1;
    }
    for symbol in entries(report, "symbols", "changed") {
        files
            .entry(
                symbol["after"]["path"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
            .or_default()
            .changed_symbols += 1;
    }
    for edge in entries(report, "edges", "added") {
        files
            .entry(edge["source_path"].as_str().unwrap_or_default().to_owned())
            .or_default()
            .added_edges += 1;
    }
    for edge in entries(report, "edges", "removed") {
        files
            .entry(edge["source_path"].as_str().unwrap_or_default().to_owned())
            .or_default()
            .removed_edges += 1;
    }
    report["files"] = json!(files);
}

fn entries<'a>(report: &'a Value, section: &str, field: &str) -> &'a [Value] {
    report[section][field].as_array().map_or(&[], Vec::as_slice)
}
