mod admit;

use super::{
    Callee, CandidateTarget, DefinitionCount, Enclosing, Root,
    cost::{CANDIDATE_SAMPLE, CompactCalleesBudget, NAME_MATCH, callee_cost, target_cost},
    count,
    narrowing::{self, Owners, Selection, TargetCache},
    pack::Pack,
    semantic::{SemanticCache, callees::collect_scip_callees},
    source::Location,
    state::State,
    types::CallSite,
};
use crate::{BudgetFormat, TruncationReason};
use admit::{admit_compact, push_scip_callee};
use rhumbly_core::Certainty;
use rhumbly_store::{CallDefinition, StoreError, StoredReference};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Outgoing {
    wanted: BTreeMap<(i64, u32), usize>,
    loaded: BTreeSet<i64>,
    sites: BTreeMap<(i64, u32), Vec<StoredReference>>,
    targets: TargetCache,
    owners: Owners,
    semantic: SemanticCache,
    scanned: usize,
}

/// Targets listed for one call and what the listing left out.
struct Listed {
    targets: Vec<CandidateTarget>,
    cost: usize,
    /// Candidates whose file changed or whose row failed grounding.
    excluded: usize,
    /// Name-matched definitions the receiver policy removed before listing.
    narrowed: usize,
    budget_cut: bool,
}

pub(super) fn direct(state: &mut State<'_, '_>, roots: &[Root]) -> Result<Vec<Callee>, StoreError> {
    let mut outgoing = Outgoing::default();
    for (definition, _) in roots {
        *outgoing
            .wanted
            .entry((definition.extraction_id, definition.ordinal))
            .or_default() += 1;
    }
    let mut results = Vec::new();
    let mut compact_budget = (state.request.format == BudgetFormat::Compact)
        .then(|| CompactCalleesBudget::new(state.request.all_candidates, state.request.snippet));
    for root in roots {
        if state.full() {
            break;
        }
        let id = root.0.extraction_id;
        outgoing.load_sites(state, id)?;
        let key = (id, root.0.ordinal);
        let sites = outgoing.sites.remove(&key).unwrap_or_default();
        let (scip_sites, upgraded_ts) =
            collect_scip_callees(state, &mut outgoing.semantic, root, &sites)?;
        for scip in scip_sites {
            if state.full() {
                break;
            }
            push_scip_callee(state, root, scip, compact_budget.as_mut(), &mut results);
        }
        for (idx, reference) in sites.iter().enumerate() {
            if upgraded_ts.contains(&idx) {
                continue;
            }
            if state.full() {
                break;
            }
            match narrowing::reaches_method(
                state,
                &mut outgoing.owners,
                &mut outgoing.targets,
                reference,
                &root.0.symbol.path,
                root.1.language,
                Some(&root.0),
            )? {
                Some(true) => {}
                Some(false) => continue,
                None => break,
            }
            // Once the output is full, further calls are counted but not read.
            if let Some(reason) = state.pack.reason {
                state.pack.omit(1, reason);
            } else if !outgoing.collect(
                state,
                root,
                reference,
                compact_budget.as_mut(),
                &mut results,
            )? {
                break;
            }
        }
        // Keep the group only while another path needs the same extraction and ordinal.
        if !sites.is_empty()
            && let Some(remaining) = outgoing.wanted.get_mut(&key)
        {
            *remaining -= 1;
            if *remaining > 0 {
                outgoing.sites.insert(key, sites);
            }
        }
        if state.reasons.contains("lookup_memory_cap") {
            break;
        }
    }
    Ok(results)
}

impl Outgoing {
    fn load_sites(&mut self, state: &mut State<'_, '_>, id: i64) -> Result<(), StoreError> {
        if !self.loaded.insert(id) {
            return Ok(());
        }
        let remaining = state.limits().scan_cap.saturating_sub(self.scanned);
        if remaining == 0 {
            state.reasons.insert("scan_cap");
            return Ok(());
        }
        let found = state.snapshot.by_extraction(id, remaining + 1);
        let Some(mut scan) = state.guard(found)? else {
            return Ok(());
        };
        state.ground.files.skipped.invalid_index_entries += scan.invalid;
        if scan.references.len() > remaining {
            state.reasons.insert("scan_cap");
            scan.references.truncate(remaining);
        }
        self.scanned += scan.references.len();
        for reference in scan.references {
            if let Some(ordinal) = reference.enclosing
                && self.wanted.contains_key(&(id, ordinal))
            {
                self.sites.entry((id, ordinal)).or_default().push(reference);
            }
        }
        Ok(())
    }

    /// Adds one callee entry or records it as omitted. Returns false when a lookup cap ends the
    /// query.
    fn collect(
        &mut self,
        state: &mut State<'_, '_>,
        root: &Root,
        reference: &StoredReference,
        compact_budget: Option<&mut CompactCalleesBudget>,
        results: &mut Vec<Callee>,
    ) -> Result<bool, StoreError> {
        let definition = &root.1;
        let location = Location {
            path: &definition.path,
            hash: definition.provenance.file_hash,
            extractor: &definition.provenance.extractor,
            language: definition.language,
        };
        let Some(site) = state
            .ground
            .site(location, reference, Some(Enclosing::from(definition)))
        else {
            return Ok(true);
        };
        let call = narrowing::Site {
            reference,
            path: &root.0.symbol.path,
            language: definition.language,
            enclosing: Some(&root.0),
        };
        let mut renamed = None;
        let scan = match narrowing::renamed(state, &mut self.owners, &mut self.targets, &call)? {
            Some((scan, selection)) => {
                renamed = Some(selection);
                Some(scan)
            }
            None => self.targets.rows(state, &reference.name, root.1.language)?,
        };
        let Some(scan) = scan else {
            return Ok(false);
        };
        let total = count(
            scan.definitions.len(),
            state.limits().count_cap,
            scan.omitted_paths > 0,
        );
        let needed = callee_cost(state.request.format, &site, &root.1);
        if !state.pack.admit(needed) {
            return Ok(true);
        }
        // Compact charges depend on the rows already printed, so every target is listed first.
        let budget = match compact_budget {
            Some(_) => usize::MAX,
            None => state.pack.remaining() - needed,
        };
        let limits = (budget, state.limits().target_cap);
        let policy = match renamed {
            Some(selection) => selection,
            None => narrowing::narrow(
                state,
                &mut self.owners,
                reference,
                &root.0.symbol.path,
                definition.language,
                Some(&root.0),
                Some(&scan),
            )?,
        };
        let listed = list_targets(state, &policy, &scan.definitions, limits);
        if let Some(compact) = compact_budget {
            let callee = callee(root, site, listed, total);
            admit_compact(&mut state.pack, compact, callee, results);
        } else if charge(&mut state.pack, needed, &listed) {
            results.push(callee(root, site, listed, total));
        }
        Ok(true)
    }
}

/// Spends the budget on a callee entry and its listed targets.
/// A cut listing still records the dropped target; an entry with none listed is refused.
fn charge(pack: &mut Pack, needed: usize, listed: &Listed) -> bool {
    if listed.budget_cut && listed.targets.is_empty() {
        pack.omit(1, TruncationReason::Budget);
        return false;
    }
    if !pack.offer(needed + listed.cost) {
        return false;
    }
    if listed.budget_cut {
        pack.cut_target();
    }
    true
}

fn callee(root: &Root, site: CallSite, listed: Listed, total: DefinitionCount) -> Callee {
    let unresolved = total.count == 0;
    Callee {
        definition: root.1.clone(),
        site,
        targets: listed.targets,
        total,
        unresolved,
        targets_excluded_stale: listed.excluded,
        targets_excluded_narrowing: listed.narrowed,
        certainty: if unresolved {
            Certainty::Unresolved
        } else {
            Certainty::Candidate
        },
    }
}

/// Grounds candidates in rank order within the target cap and a byte budget.
/// `limits` is the byte budget and the target cap.
fn list_targets(
    state: &mut State<'_, '_>,
    policy: &Selection<'_>,
    definitions: &[CallDefinition],
    limits: (usize, usize),
) -> Listed {
    let (budget, target_cap) = limits;
    let mut listed = Listed {
        targets: Vec::new(),
        cost: 0,
        excluded: 0,
        narrowed: definitions
            .iter()
            .filter(|candidate| !policy.allows(candidate))
            .count(),
        budget_cut: false,
    };
    for candidate in definitions
        .iter()
        .filter(|candidate| policy.allows(candidate))
    {
        if listed.targets.len() == target_cap {
            state.reasons.insert("target_cap");
            break;
        }
        if state.stopped() {
            break;
        }
        let Some(hit) = state.ground.definition(candidate) else {
            listed.excluded += 1;
            continue;
        };
        let target = policy.target(hit);
        let sampled = !state.request.all_candidates && target.resolution == NAME_MATCH;
        // Output shows only a sample of name matches, so the rest occupy no bytes.
        let cost = if sampled && listed.targets.len() >= CANDIDATE_SAMPLE {
            0
        } else {
            target_cost(state.request.format, &target)
        };
        if listed.cost + cost > budget {
            listed.budget_cut = true;
            break;
        }
        listed.cost += cost;
        listed.targets.push(target);
    }
    listed
}
