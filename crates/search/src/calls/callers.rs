use super::{
    CallSite, CallerGroup, CallerLink, CandidateTarget, DefinitionCount, Root,
    aliases::Aliases,
    cost::{CompactCallersBudget, caller_cost, link_cost, site_minimum},
    count, folds_case, invocable,
    narrowing::{Owners, Selection, TargetCache},
    semantic::{SemanticCache, callers::VerifiedIncoming},
    state::State,
};
use crate::symbols::SymbolHit;
use rhumbly_core::{Certainty, Language, RelativePath};
use rhumbly_store::{CallDefinition, CallReference, ReferenceScan, StoreError};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

mod incoming;
mod overloads;
mod path;
pub(super) use path::find_path;

type NodeKey = (RelativePath, i64, u32);
type NameKey = (String, Language);

#[derive(Default)]
struct Traversal {
    groups: BTreeMap<NodeKey, CallerGroup>,
    visited: BTreeSet<NodeKey>,
    counts: BTreeMap<NameKey, DefinitionCount>,
    scans: BTreeMap<NameKey, Rc<ReferenceScan>>,
    scanned: usize,
    targets: TargetCache,
    owners: Owners,
    semantic: SemanticCache,
    compact_budget: Option<CompactCallersBudget>,
    aliases: Aliases,
    /// Where each call site of a queried name was listed; None once it was only counted.
    listed: BTreeMap<overloads::SiteKey, Option<overloads::Place>>,
}

enum IncomingMatch<'a> {
    Verified(Box<VerifiedIncoming>),
    Syntactic {
        row: &'a CallReference,
        policy: Selection<'a>,
    },
}

/// Walks incoming name-match links breadth-first, one pinned snapshot for every level.
pub(super) fn traverse(
    state: &mut State<'_, '_>,
    roots: &[Root],
    max_depth: usize,
) -> Result<Vec<CallerGroup>, StoreError> {
    let mut traversal = Traversal::default();
    if state.request.format == crate::BudgetFormat::Compact {
        let root_hits: Vec<SymbolHit> = roots.iter().map(|(_, hit)| hit.clone()).collect();
        traversal.compact_budget = Some(CompactCallersBudget::new(
            &root_hits,
            max_depth,
            state.request.all_candidates,
            state.request.snippet,
        ));
    }
    traversal
        .visited
        .extend(roots.iter().map(|(definition, _)| key(definition)));
    let mut frontier = Vec::new();
    for depth in 1..=max_depth {
        let layer = if depth == 1 { roots } else { &frontier };
        let mut next = Vec::new();
        for target in layer {
            if state.full() {
                break;
            }
            let mut ambiguity = None;
            traversal.incoming(state, target, depth == 1, |traversal, state, matched| {
                if state.full() {
                    return Ok(false);
                }
                // A site already listed gets the other overload as one more possible target.
                let site = overloads::site_key(&matched, target, depth);
                if let Some(place) = traversal.listed.get(&site).cloned() {
                    if let Some(place) = place {
                        traversal.add_target(state, &place, matched.candidate(target));
                    }
                    return Ok(true);
                }
                // Once the output is full, further links are counted but not built.
                if !state.pack.admit(site_minimum(state.request.format)) {
                    traversal.listed.insert(site, None);
                    return Ok(true);
                }
                let count = match ambiguity {
                    Some(count) => count,
                    None => match traversal.ambiguity(
                        state,
                        &target.0.symbol.name,
                        target.1.language,
                    )? {
                        Some(count) => *ambiguity.insert(count),
                        None => return Ok(false),
                    },
                };
                let candidate = matched.candidate(target);
                let place = match matched {
                    IncomingMatch::Verified(item) => traversal.push_link(
                        state,
                        item.site,
                        item.caller,
                        candidate,
                        depth,
                        &mut next,
                        count,
                    ),
                    IncomingMatch::Syntactic { row, .. } => {
                        traversal.link(state, row, candidate, depth, &mut next, count)
                    }
                };
                traversal.listed.insert(site, place);
                Ok(true)
            })?;
        }
        if state.pack.reason.is_some() {
            state.pack.uncounted |= depth < max_depth;
            break;
        }
        if next.is_empty() || state.timed_out {
            break;
        }
        if depth == max_depth {
            state.frontier_unexpanded = true;
        }
        frontier = next;
    }
    Ok(ordered(traversal.groups))
}

fn link_order(link: &CallerLink) -> (usize, Reverse<bool>, &RelativePath, u64, &RelativePath, u64) {
    (
        link.depth,
        Reverse(link.target.certainty == Certainty::VerifiedStatic),
        &link.site.path,
        link.site.range.start(),
        &link.target.definition.path,
        link.target.definition.byte_range.start(),
    )
}

fn first_link(group: &CallerGroup) -> (usize, Reverse<bool>, &RelativePath, u64) {
    let link = &group.links[0];
    (
        link.depth,
        Reverse(link.target.certainty == Certainty::VerifiedStatic),
        &link.site.path,
        link.site.range.start(),
    )
}

/// Orders links within groups, then groups by their first link.
fn ordered(groups: BTreeMap<NodeKey, CallerGroup>) -> Vec<CallerGroup> {
    let mut groups: Vec<_> = groups.into_values().collect();
    for group in &mut groups {
        group
            .links
            .sort_by(|a, b| link_order(a).cmp(&link_order(b)));
    }
    groups.sort_by(|a, b| first_link(a).cmp(&first_link(b)));
    groups
}

impl Traversal {
    fn ambiguity(
        &mut self,
        state: &mut State<'_, '_>,
        name: &str,
        language: Language,
    ) -> Result<Option<DefinitionCount>, StoreError> {
        let key = (name.to_owned(), language);
        if let Some(&count) = self.counts.get(&key) {
            return Ok(Some(count));
        }
        let cap = state.limits().count_cap;
        let counted = state.snapshot.count_definitions(
            &invocable(name, folds_case(language)),
            Some(language),
            cap + 1,
        );
        let Some(length) = state.guard(counted)? else {
            return Ok(None);
        };
        let ambiguity = count(length, cap, false);
        self.counts.insert(key, ambiguity);
        Ok(Some(ambiguity))
    }

    fn link(
        &mut self,
        state: &mut State<'_, '_>,
        row: &CallReference,
        candidate: CandidateTarget,
        depth: usize,
        next: &mut Vec<Root>,
        ambiguity: DefinitionCount,
    ) -> Option<overloads::Place> {
        let (site, hit) = state.reference(row)?;
        let caller = row.enclosing.clone().zip(hit);
        self.push_link(state, site, caller, candidate, depth, next, ambiguity)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_link(
        &mut self,
        state: &mut State<'_, '_>,
        site: CallSite,
        caller: Option<(CallDefinition, SymbolHit)>,
        candidate: CandidateTarget,
        depth: usize,
        next: &mut Vec<Root>,
        ambiguity: DefinitionCount,
    ) -> Option<overloads::Place> {
        let node = caller.as_ref().map(|(def, _)| key(def));
        if self.node_cap_reached(state, node.as_ref()) {
            return None;
        }
        let group_key = node.clone().unwrap_or_else(|| (site.path.clone(), -1, 0));
        let caller_hit = caller.as_ref().map(|(_, hit)| hit);
        // The caller's definition is serialized once per group, not once per link.
        let header = if self.groups.contains_key(&group_key) {
            0
        } else {
            caller_hit.map_or(0, |hit| caller_cost(state.request.format, hit))
        };
        let link = CallerLink {
            site,
            target: candidate,
            other_targets: Vec::new(),
            ambiguity,
            depth,
        };
        let cost = if let Some(budget) = self.compact_budget.as_ref() {
            budget.cost(&link, caller_hit)
        } else {
            header + link_cost(state.request.format, &link, caller_hit)
        };
        if !state.pack.offer(cost) {
            return None;
        }
        if let Some(budget) = self.compact_budget.as_mut() {
            budget.record(&link, caller_hit);
        }
        let group = self
            .groups
            .entry(group_key.clone())
            .or_insert_with(|| CallerGroup {
                caller: caller_hit.cloned(),
                links: Vec::new(),
            });
        let place = (group_key, group.links.len());
        group.links.push(link);
        if let (Some(node), Some((definition, hit))) = (node, caller)
            && self.visited.insert(node)
        {
            next.push((definition, hit));
        }
        Some(place)
    }

    /// A new node past the node cap drops the link and records the cap.
    fn node_cap_reached(&self, state: &mut State<'_, '_>, node: Option<&NodeKey>) -> bool {
        let reached = node.is_some_and(|node| {
            !self.visited.contains(node) && self.visited.len() >= state.limits().node_cap
        });
        if reached {
            state.reasons.insert("node_cap");
            state.pack.dropped(1);
        }
        reached
    }
}

fn key(definition: &CallDefinition) -> NodeKey {
    (
        definition.symbol.path.clone(),
        definition.extraction_id,
        definition.ordinal,
    )
}

#[cfg(test)]
#[path = "callers/tests.rs"]
mod tests;
