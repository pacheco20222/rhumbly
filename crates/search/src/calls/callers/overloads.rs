//! One call site that several overloads of a method may answer is listed once (FR-04).

use super::{IncomingMatch, NodeKey, Traversal};
use crate::calls::{
    CandidateTarget, Root, cost::target_cost, semantic::verified_target, state::State,
};
use rhumbly_core::{Certainty, RelativePath, SymbolKind};

/// A call site at one depth, and what it was found to reach: the qualified name of a method,
/// whose overloads share it, or one free definition.
pub(super) type SiteKey = (
    RelativePath,
    u64,
    usize,
    String,
    Option<(RelativePath, u64)>,
);
/// The caller group and link that list a site.
pub(super) type Place = (NodeKey, usize);

pub(super) fn site_key(matched: &IncomingMatch<'_>, target: &Root, depth: usize) -> SiteKey {
    let (path, start) = match matched {
        IncomingMatch::Verified(item) => (&item.site.path, item.site.range.start()),
        IncomingMatch::Syntactic { row, .. } => (&row.path, row.reference.range.start()),
    };
    let hit = &target.1;
    let overloaded = matches!(hit.kind, SymbolKind::Method | SymbolKind::Constructor);
    let single = (!overloaded).then(|| (hit.path.clone(), hit.byte_range.start()));
    (
        path.clone(),
        start,
        depth,
        hit.qualified_name.clone(),
        single,
    )
}

impl IncomingMatch<'_> {
    pub(super) fn candidate(&self, target: &Root) -> CandidateTarget {
        match self {
            Self::Verified(item) => verified_target(target.1.clone(), &item.extractor),
            Self::Syntactic { policy, .. } => policy.target(target.1.clone()),
        }
    }
}

fn strength(certainty: Certainty) -> u8 {
    match certainty {
        Certainty::VerifiedStatic => 2,
        Certainty::Inferred => 1,
        _ => 0,
    }
}

impl Traversal {
    /// Adds a possible target to a listed site. The best evidence stays first.
    pub(super) fn add_target(
        &mut self,
        state: &mut State<'_, '_>,
        (group, index): &Place,
        mut candidate: CandidateTarget,
    ) {
        let Some(link) = self
            .groups
            .get_mut(group)
            .and_then(|group| group.links.get_mut(*index))
        else {
            return;
        };
        let same = |other: &CandidateTarget| {
            other.definition.path == candidate.definition.path
                && other.definition.byte_range == candidate.definition.byte_range
        };
        if same(&link.target) || link.other_targets.iter().any(same) {
            return;
        }
        if link.other_targets.len() + 1 >= state.limits().target_cap {
            state.reasons.insert("target_cap");
            return;
        }
        if !state
            .pack
            .detail(target_cost(state.request.format, &candidate))
        {
            state.pack.cut_target();
            return;
        }
        if strength(candidate.certainty) > strength(link.target.certainty) {
            std::mem::swap(&mut link.target, &mut candidate);
        }
        link.other_targets.push(candidate);
    }
}
