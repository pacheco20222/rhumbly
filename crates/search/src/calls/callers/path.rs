use super::{IncomingMatch, NodeKey, Traversal, key};
use crate::calls::{
    CallPath, CallSite, CandidateTarget, PathStep, Root,
    cost::{path_cost, step_cost},
    semantic::verified_target,
    state::State,
};
use crate::symbols::SymbolHit;
use rhumbly_store::{CallDefinition, StoreError};
use std::collections::{BTreeMap, BTreeSet};

/// Search backwards over the same grounded edges as callers. Each visited node records
/// its next hop toward any destination, so reconstructing the result follows call direction.
pub(in crate::calls) fn find_path(
    state: &mut State<'_, '_>,
    from: Vec<Root>,
    mut frontier: Vec<Root>,
    max_depth: usize,
) -> Result<Option<CallPath>, StoreError> {
    if from.is_empty() || frontier.is_empty() {
        return Ok(None);
    }
    let starts: BTreeSet<_> = from.iter().map(|(row, _)| key(row)).collect();
    let mut traversal = Traversal::default();
    traversal
        .visited
        .extend(frontier.iter().map(|(row, _)| key(row)));
    let mut successors = BTreeMap::new();
    for depth in 0..=max_depth {
        if let Some((row, start)) = frontier.iter().find(|(row, _)| starts.contains(&key(row))) {
            return Ok(pack_path(state, key(row), start.clone(), successors));
        }
        if state.stopped() || frontier.is_empty() {
            break;
        }
        if depth == max_depth {
            state.frontier_unexpanded = true;
            break;
        }
        frontier = expand(state, &mut traversal, frontier, &starts, &mut successors)?;
    }
    Ok(None)
}

fn expand(
    state: &mut State<'_, '_>,
    traversal: &mut Traversal,
    frontier: Vec<Root>,
    starts: &BTreeSet<NodeKey>,
    successors: &mut BTreeMap<NodeKey, (NodeKey, PathStep)>,
) -> Result<Vec<Root>, StoreError> {
    let mut next = Vec::new();
    for target in frontier {
        if state.stopped() {
            break;
        }
        let destination = key(&target.0);
        let mut found = false;
        traversal.incoming(state, &target, false, |traversal, state, matched| {
            let (site, source, caller, candidate) = match matched {
                IncomingMatch::Verified(item) => {
                    let Some((source, caller)) = item.caller else {
                        return Ok(true);
                    };
                    let candidate = verified_target(target.1.clone(), &item.extractor);
                    (item.site, source, caller, candidate)
                }
                IncomingMatch::Syntactic { row, policy } => {
                    let Some(source) = row.enclosing.clone() else {
                        return Ok(true);
                    };
                    let node = key(&source);
                    if traversal.visited.contains(&node)
                        || traversal.node_cap_reached(state, Some(&node))
                    {
                        return Ok(true);
                    }
                    let Some((site, Some(caller))) = state.reference(row) else {
                        return Ok(true);
                    };
                    (site, source, caller, policy.target(target.1.clone()))
                }
            };
            found = record_step(
                traversal,
                state,
                site,
                source,
                caller,
                candidate,
                &destination,
                starts,
                successors,
                &mut next,
            );
            Ok(!found)
        })?;
        if found {
            break;
        }
    }
    Ok(next)
}

#[allow(clippy::too_many_arguments)]
fn record_step(
    traversal: &mut Traversal,
    state: &mut State<'_, '_>,
    site: CallSite,
    source: CallDefinition,
    caller: SymbolHit,
    candidate: CandidateTarget,
    destination: &NodeKey,
    starts: &BTreeSet<NodeKey>,
    successors: &mut BTreeMap<NodeKey, (NodeKey, PathStep)>,
    next: &mut Vec<Root>,
) -> bool {
    let node = key(&source);
    if traversal.visited.contains(&node) || traversal.node_cap_reached(state, Some(&node)) {
        return false;
    }
    traversal.visited.insert(node.clone());
    let step = PathStep {
        site,
        target: candidate,
    };
    let found = starts.contains(&node);
    successors.insert(node, (destination.clone(), step));
    next.push((source, caller));
    found
}

fn pack_path(
    state: &mut State<'_, '_>,
    mut node: NodeKey,
    start: SymbolHit,
    mut successors: BTreeMap<NodeKey, (NodeKey, PathStep)>,
) -> Option<CallPath> {
    let format = state.request.format;
    let mut cost = path_cost(format, &start);
    let mut steps = Vec::new();
    while let Some((destination, step)) = successors.remove(&node) {
        cost += step_cost(format, &step.site, &step.target);
        steps.push(step);
        node = destination;
    }
    state.pack.offer(cost).then_some(CallPath { start, steps })
}
