use super::hierarchy::BaseLinks;
use super::nodes::{FileExtraction, LookupIndex, SymbolEntry, file_node_id, normalize_key};
use super::semantic::VerifiedCall;
use crate::{Edge, EdgeKind, Evidence, GraphBuilder, GraphError, GraphLimits, NodeId};
use rhumbly_core::{
    Certainty, Language, ReceiverKind, ReferenceKind, RelativePath, split_arity, split_global,
};
use rhumbly_store::{CallSnapshot, StoredReference};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

mod config;
mod imported;
mod method_values;
mod php;
mod plain;
mod rust;
use imported::ImportResolver;
use method_values::method_value_targets;

pub(super) struct CollectedCalls {
    pub(super) edges: Vec<Edge>,
    pub(super) scan_capped: bool,
}

pub(super) fn remove_verified_duplicates(
    candidates: &mut CollectedCalls,
    verified: &[VerifiedCall],
) {
    let sites: BTreeSet<_> = verified
        .iter()
        .map(|call| {
            (
                &call.source,
                &call.target,
                &call.evidence.path,
                call.evidence.byte_range.start(),
                call.evidence.byte_range.end(),
            )
        })
        .collect();
    candidates.edges.retain(|edge| {
        !edge.evidence.first().is_some_and(|evidence| {
            let range = evidence.byte_range;
            sites
                .range(
                    (&edge.source, &edge.target, &evidence.path, range.start(), 0)
                        ..=(
                            &edge.source,
                            &edge.target,
                            &evidence.path,
                            range.end(),
                            u64::MAX,
                        ),
                )
                .any(|&(_, _, _, _, verified_end)| verified_end <= range.end())
        })
    });
}

pub(super) fn project_test_edges(
    test_symbols: &BTreeSet<NodeId>,
    symbol_ids: &BTreeSet<NodeId>,
    verified_calls: &[VerifiedCall],
    candidate_calls: &[Edge],
    builder: &mut GraphBuilder,
) -> Result<(), GraphError> {
    if test_symbols.is_empty() || builder.edges_truncated() {
        return Ok(());
    }
    let mut linked = BTreeSet::new();
    for call in verified_calls {
        if test_symbols.contains(&call.source)
            && symbol_ids.contains(&call.target)
            && call.source != call.target
            && linked.insert((call.source.clone(), call.target.clone()))
        {
            let mut evidence = call.evidence.clone();
            evidence.certainty = Certainty::Inferred;
            if !builder.try_add_edge(Edge {
                source: call.source.clone(),
                target: call.target.clone(),
                kind: EdgeKind::Tests,
                certainty: Certainty::Inferred,
                evidence: vec![evidence],
                build_context: None,
            })? {
                return Ok(());
            }
        }
    }
    for call in candidate_calls {
        if test_symbols.contains(&call.source)
            && symbol_ids.contains(&call.target)
            && call.source != call.target
            && linked.insert((call.source.clone(), call.target.clone()))
            && !builder.try_add_edge(Edge {
                source: call.source.clone(),
                target: call.target.clone(),
                kind: EdgeKind::Tests,
                certainty: call.certainty,
                evidence: call.evidence.clone(),
                build_context: None,
            })?
        {
            return Ok(());
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_call_edges(
    snapshot: &CallSnapshot<'_>,
    workspace_root: Option<&Path>,
    extractions: &BTreeSet<FileExtraction>,
    symbol_by_key: &BTreeMap<(RelativePath, String, u32), usize>,
    symbols: &[SymbolEntry],
    lookup: &LookupIndex,
    limits: GraphLimits,
    builder: &GraphBuilder,
    bases: &BaseLinks,
) -> Result<CollectedCalls, GraphError> {
    if builder.edges_truncated() || limits.max_edges == 0 {
        return Ok(CollectedCalls {
            edges: Vec::new(),
            scan_capped: false,
        });
    }
    // Without every node, a second definition could be missing.
    let nodes_truncated = builder.nodes_truncated();
    let mut import_resolver = ImportResolver::new(snapshot, workspace_root);
    let mut edges = Vec::new();
    let ref_cap = limits.max_edges.saturating_add(1);
    for extraction in extractions {
        let scan = snapshot.by_extraction(extraction.extraction_id, ref_cap)?;
        let scan_capped = scan.references.len() > limits.max_edges;
        let file_id = file_node_id(&extraction.path)?;
        for reference in scan.references {
            snapshot.check_deadline()?;
            let enclosing = reference
                .enclosing
                .and_then(|ordinal| {
                    symbol_by_key.get(&(
                        extraction.path.clone(),
                        extraction.extractor.clone(),
                        ordinal,
                    ))
                })
                .map(|&index| &symbols[index]);
            let source = enclosing.map_or(&file_id, |symbol| &symbol.id);
            if !builder.contains_node(source) {
                continue;
            }
            // Without every node, a second definition could be missing.
            let linked = if nodes_truncated {
                None
            } else {
                rust::linked(
                    &mut import_resolver,
                    extraction.language,
                    &reference,
                    &extraction.path,
                    symbols,
                    lookup,
                )?
            };
            let method_value = reference.kind == ReferenceKind::MethodValue;
            let (targets, certainty) = if let Some(linked) = linked {
                linked
            } else {
                let key = normalize_key(extraction.language, &reference.name);
                let found = lookup.invocable_by_name.get(&(extraction.language, key));
                let Some(candidates) = found else {
                    continue;
                };
                if method_value {
                    method_value_targets(
                        &reference,
                        enclosing,
                        candidates,
                        symbols,
                        extraction.language,
                    )
                } else if !nodes_truncated
                    && let Some(targets) = import_resolver.targets(
                        extraction.language,
                        &reference,
                        &extraction.path,
                        candidates,
                        symbols,
                        lookup,
                    )?
                {
                    (targets, Certainty::Inferred)
                } else if !nodes_truncated
                    && let Some(target) =
                        plain::target(&reference, &extraction.path, candidates, symbols, lookup)
                {
                    (vec![target], Certainty::Inferred)
                } else {
                    narrow_targets(
                        extraction.language,
                        &reference,
                        enclosing,
                        candidates,
                        symbols,
                        lookup,
                        bases,
                    )
                }
            };
            for target in targets {
                if !builder.contains_node(&target.id) {
                    continue;
                }
                edges.push(Edge {
                    source: source.clone(),
                    target: target.id.clone(),
                    kind: if method_value {
                        EdgeKind::References
                    } else {
                        EdgeKind::Calls
                    },
                    certainty,
                    evidence: vec![Evidence {
                        path: extraction.path.clone(),
                        file_hash: extraction.file_hash,
                        byte_range: reference.range,
                        extractor: extraction.extractor.clone(),
                        certainty,
                    }],
                    build_context: None,
                });
                if edges.len() >= limits.max_edges {
                    return Ok(CollectedCalls { edges, scan_capped });
                }
            }
        }
        if scan_capped {
            return Ok(CollectedCalls {
                edges,
                scan_capped: true,
            });
        }
    }
    Ok(CollectedCalls {
        edges,
        scan_capped: false,
    })
}

fn narrow_targets<'a>(
    language: Language,
    reference: &StoredReference,
    enclosing: Option<&'a SymbolEntry>,
    candidates: &[usize],
    symbols: &'a [SymbolEntry],
    lookup: &LookupIndex,
    bases: &BaseLinks,
) -> (Vec<&'a SymbolEntry>, Certainty) {
    if language == Language::Php
        && let Some(resolved) = php::targets(reference, candidates, symbols, lookup, bases)
    {
        return resolved;
    }
    let qualifier = reference.qualifier.as_deref();
    let own_receiver = reference.receiver == ReceiverKind::SelfLike
        && qualifier
            .is_none_or(|name| matches!(name, "self" | "Self" | "this" | "$this" | "static"));
    // A Go qualified receiver type must never be matched without its package.
    let receiver_type = reference
        .receiver_type
        .as_deref()
        .filter(|_| !(language == Language::Go && reference.import_ordinal.is_some()))
        .or_else(|| {
            enclosing
                .filter(|_| own_receiver)
                .and_then(|symbol| symbol.container.as_deref())
        })
        .map(bare_type_name)
        .filter(|name| !name.is_empty());
    let qualifier = qualifier
        .filter(|_| !own_receiver)
        .map(|q| normalize_qualifier(language, q))
        .filter(|q| !q.is_empty());
    if receiver_type.is_none() && qualifier.is_none() {
        return (
            candidates.iter().map(|&idx| &symbols[idx]).collect(),
            Certainty::Candidate,
        );
    }
    let matched: Vec<&SymbolEntry> = candidates
        .iter()
        .map(|&idx| &symbols[idx])
        .filter(|sym| {
            receiver_type.is_none_or(|ty| matches_receiver_type(language, sym, ty))
                && qualifier
                    .as_deref()
                    .is_none_or(|q| matches_qualifier(language, sym, &reference.name, q))
        })
        .collect();
    if matched.is_empty()
        && let Some(receiver) = receiver_type
    {
        let inherited = bases.inherited(lookup.match_base(language, receiver), |owner| {
            candidates
                .iter()
                .map(|&idx| &symbols[idx])
                .filter(|sym| {
                    matches_receiver_type(language, sym, owner)
                        && qualifier
                            .as_deref()
                            .is_none_or(|q| matches_qualifier(language, sym, &reference.name, q))
                })
                .collect()
        });
        return (inherited, Certainty::Candidate);
    }
    let path_to_free = language == Language::Rust
        && reference.receiver == ReceiverKind::Path
        && matched
            .iter()
            .any(|sym| rhumbly_adapters::rust_modules::is_free(sym.kind));
    let certainty = if matched.len() == 1 && !path_to_free {
        Certainty::Inferred
    } else {
        Certainty::Candidate
    };
    (matched, certainty)
}

fn bare_type_name(raw: &str) -> &str {
    let (stripped, _) = split_global(raw);
    let (bare, _) = split_arity(stripped);
    bare
}

fn normalize_qualifier(language: Language, raw: &str) -> String {
    let trimmed = if language == Language::Rust {
        raw.strip_prefix("crate.")
            .or_else(|| raw.strip_prefix("self."))
            .or_else(|| raw.strip_prefix("super."))
            .unwrap_or(raw)
    } else {
        raw
    };
    let (stripped, _) = split_global(trimmed);
    let (bare, _) = split_arity(stripped);
    normalize_key(language, bare)
}

fn matches_receiver_type(language: Language, sym: &SymbolEntry, receiver_type: &str) -> bool {
    let Some(container) = sym.container.as_deref() else {
        return false;
    };
    let norm_type = normalize_key(language, receiver_type);
    let norm_container = normalize_key(language, bare_type_name(container));
    norm_container == norm_type || norm_container.ends_with(&format!(".{norm_type}"))
}

fn matches_qualifier(
    language: Language,
    sym: &SymbolEntry,
    call_name: &str,
    norm_qual: &str,
) -> bool {
    let norm_name = normalize_key(language, call_name);
    let suffix = format!("{norm_qual}.{norm_name}");
    if let Some(container) = sym.container.as_deref() {
        let bare_container = normalize_key(language, bare_type_name(container));
        let norm_qname = format!("{bare_container}.{norm_name}");
        return norm_qname == suffix || norm_qname.ends_with(&format!(".{suffix}"));
    }
    let Some(module) = file_module_name(&sym.path) else {
        return false;
    };
    let norm_mod = normalize_key(language, module);
    let last_qual = norm_qual.rsplit('.').next().unwrap_or(norm_qual);
    norm_mod == last_qual
}

fn file_module_name(path: &RelativePath) -> Option<&str> {
    let mut segments = path.as_str().rsplit('/');
    let file = segments.next()?;
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    if matches!(stem, "mod" | "__init__" | "index") {
        segments.next()
    } else {
        Some(stem)
    }
}

pub(super) fn add_candidate_calls(
    collected: CollectedCalls,
    builder: &mut GraphBuilder,
) -> Result<(), GraphError> {
    for edge in collected.edges {
        if !builder.try_add_edge(edge)? {
            return Ok(());
        }
    }
    if collected.scan_capped {
        builder.mark_edges_truncated();
    }
    Ok(())
}
