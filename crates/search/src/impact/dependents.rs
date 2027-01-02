use super::{
    Change, Definition, Evidence, ImpactError, ImpactReport, ImpactRequest, SymbolChange,
    TypeUsage,
    symbols::{ChangeRef, is_type},
};
use crate::{
    calls::{CallLimits, CallResults, CallerLink, INVOCABLE, impact_callers},
    deadline::Deadline,
    symbols::SymbolHit,
};
use rhumbly_core::{
    Certainty, Freshness, Language, RelativePath, SymbolKind, split_arity, split_global,
    valid_value_type,
};
use rhumbly_store::{CallDefinition, CallSnapshot, StoreError};
use rhumbly_workspace::{WalkedFile, Workspace};
mod deeper;
mod partial;
mod paths;
mod select;
use paths::{node, node_from_definition};
use std::collections::BTreeMap;

pub(super) struct Root {
    cause: SymbolChange,
    row: CallDefinition,
    fact: Definition,
}

pub(super) fn collect_roots(
    change: &ChangeRef<'_>,
    cause: SymbolChange,
    roots: &mut Vec<Root>,
    report: &mut ImpactReport,
) {
    let declaration = change.declaration;
    let is_type = is_type(declaration.fact.symbol_kind);
    if is_type && change.kind != Change::Added {
        report.note("type_usages_not_expanded");
    }
    if change.kind == Change::Added {
        return;
    }
    let members = change.source.iter().filter(|member| {
        is_type
            && matches!(
                member.fact.symbol_kind,
                SymbolKind::Method | SymbolKind::Constructor
            )
            && member.row.symbol.container.as_deref()
                == Some(declaration.fact.qualified_name.as_str())
    });
    let direct = INVOCABLE
        .contains(&declaration.fact.symbol_kind)
        .then_some(declaration);
    for root in direct.into_iter().chain(members) {
        if roots.len() >= CallLimits::default().node_cap {
            report.truncate("node_cap");
            break;
        }
        roots.push(Root {
            cause: cause.clone(),
            row: root.row.clone(),
            fact: root.fact.clone(),
        });
    }
}

type Node = (RelativePath, String, u64, u64);
type Edges<'a> = BTreeMap<Node, Vec<(Option<&'a SymbolHit>, &'a CallerLink)>>;

pub(super) fn collect(
    workspace: &Workspace,
    snapshot: Option<&CallSnapshot<'_>>,
    request: &ImpactRequest,
    deadline: Deadline,
    files: &[WalkedFile],
    mut roots: Vec<Root>,
    output: &mut ImpactReport,
) -> Result<(), ImpactError> {
    let mut marker_found = !output.tests.is_empty();
    if let Some(snapshot) = snapshot
        && !deadline.expired()
    {
        expand_value_types(snapshot, request, deadline, output)?;
        partial::expand(snapshot, deadline, &mut roots, output)?;
    }
    if snapshot.is_none() && !roots.is_empty() {
        output.truncate("unavailable_call_roots");
    }
    if let Some(snapshot) = snapshot
        && !roots.is_empty()
        && !deadline.expired()
    {
        marker_found |= with_index(workspace, snapshot, request, deadline, files, roots, output)?;
    }
    if !marker_found {
        let note = super::markers::unreached_note(&workspace.root, files, deadline);
        output.note(
            if note == "no_test_markers_found" && !output.marker_scan_complete() {
                "test_markers_unconfirmed"
            } else {
                note
            },
        );
    }
    Ok(())
}

fn with_index(
    workspace: &Workspace,
    snapshot: &CallSnapshot<'_>,
    request: &ImpactRequest,
    deadline: Deadline,
    files: &[WalkedFile],
    roots: Vec<Root>,
    output: &mut ImpactReport,
) -> Result<bool, ImpactError> {
    let mut root_rows = BTreeMap::new();
    for root in &roots {
        root_rows
            .entry(node_from_definition(&root.fact))
            .or_insert_with(|| root.row.clone());
    }
    let rows: Vec<_> = root_rows.into_values().collect();
    let overlay = super::overlay::Overlay::collect(&workspace.root, snapshot, deadline, output);
    let report = impact_callers(
        workspace,
        snapshot,
        &rows,
        request.depth,
        deadline,
        files,
        &overlay,
    )??;
    for reason in report.truncation_reasons {
        output.truncate(reason);
    }
    if report.skipped.stale_files > 0 {
        output.note("stale_index");
        output.freshness = Freshness::Stale;
    }
    if report.skipped.invalid_index_entries > 0 {
        output.truncate("invalid_index_entries");
    }
    if report.unlinked_calls.count.count > 0 {
        output.note("unknown_receiver_calls");
    }
    let CallResults::Callers(groups) = report.results else {
        return Ok(false);
    };
    let mut edges = Edges::new();
    for group in &groups {
        for link in &group.links {
            for target in std::iter::once(&link.target).chain(&link.other_targets) {
                edges
                    .entry(node(&target.definition))
                    .or_default()
                    .push((group.caller.as_ref(), link));
            }
        }
    }
    let marker_found = paths::collect(
        workspace,
        &overlay.files,
        request,
        deadline,
        &edges,
        roots,
        output,
    )?;
    let search = deeper::Search {
        workspace,
        snapshot,
        roots: &rows,
        depth: request.depth,
        deadline,
        files,
        overlay: &overlay,
    };
    search.note(output)?;
    Ok(marker_found)
}

fn expand_value_types(
    snapshot: &CallSnapshot<'_>,
    request: &ImpactRequest,
    deadline: Deadline,
    output: &mut ImpactReport,
) -> Result<(), ImpactError> {
    let changed: Vec<_> = output
        .changed_symbols
        .iter()
        .filter(|symbol| symbol.kind != Change::Added && is_type(symbol.definition.symbol_kind))
        .map(|symbol| {
            (
                symbol.definition.name.clone(),
                symbol.definition.qualified_name.clone(),
                symbol.definition.language,
            )
        })
        .collect();
    for (name, qualified, language) in changed {
        if deadline.expired() || output.type_usages.len() >= request.limit {
            output.truncate("type_usage_limit");
            break;
        }
        if !valid_value_type(&name) {
            continue;
        }
        let Ok(language) = language.parse::<Language>() else {
            continue;
        };
        let remaining = request.limit.saturating_sub(output.type_usages.len());
        let scan = match snapshot.value_type_definitions(language, &name, remaining) {
            Ok(scan) => scan,
            Err(StoreError::Interrupted) => {
                output.truncate("query_timeout");
                break;
            }
            Err(error) => return Err(error.into()),
        };
        if scan.cap_hit || scan.invalid > 0 {
            output.truncate("type_usage_limit");
        }
        for row in scan.definitions {
            let Some(stored) = row.value_type.as_deref() else {
                continue;
            };
            if !names_plain_type(stored, &name) {
                continue;
            }
            if output.type_usages.len() >= request.limit {
                output.truncate("type_usage_limit");
                break;
            }
            let Some(usage) = type_usage(&row, &qualified, snapshot) else {
                continue;
            };
            if !output.usage(usage)? {
                break;
            }
        }
    }
    Ok(())
}

fn names_plain_type(stored: &str, name: &str) -> bool {
    let (bare, _) = split_global(stored);
    split_arity(bare).0 == name
}

fn type_usage(
    row: &CallDefinition,
    changed_type: &str,
    snapshot: &CallSnapshot<'_>,
) -> Option<TypeUsage> {
    let symbol = &row.symbol;
    let range = symbol.range?;
    let value_type = row.value_type.clone()?;
    let qualified_name = match &symbol.container {
        Some(container) => format!("{container}.{}", symbol.name),
        None => symbol.name.clone(),
    };
    let revision = snapshot
        .generation
        .revision
        .as_ref()
        .map_or("worktree", |revision| revision.as_str());
    Some(TypeUsage {
        path: symbol.path.clone(),
        name: symbol.name.clone(),
        qualified_name,
        symbol_kind: symbol.kind,
        value_type,
        provenance: Evidence::new(revision, symbol.file_hash, range, &symbol.extractor),
        certainty: Certainty::Candidate,
        changed_type: changed_type.to_owned(),
    })
}
