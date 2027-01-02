//! Seeds from one-hop call links of an expanded definition.
//!
//! Link evidence preserves the traversal certainty and resolution. A link whose name is shared by
//! many definitions says little, so each list is weighted by `1 / ambiguity`, links are taken
//! least ambiguous first, and links whose name has more than [`MAX_LINK_AMBIGUITY`]
//! definitions are skipped and counted.

use crate::{Anchor, Channel, Evidence, Seed};
use rhumbly_core::{Certainty, Language};
use rhumbly_search::{
    calls::{CallReport, CallResults, Callee, CandidateTarget, path_qualifier_allows},
    symbols::SymbolHit,
};
use std::collections::BTreeSet;

/// Most callers and most callees kept per expanded hit.
const LINKS_PER_HIT: usize = 10;
/// Links to names with more definitions than this are skipped.
pub(crate) const MAX_LINK_AMBIGUITY: usize = 20;

/// Seeds from one traversal and how many generic links it skipped.
#[derive(Default)]
pub(crate) struct Linked {
    pub(crate) seeds: Vec<Seed>,
    pub(crate) skipped_generic: usize,
}

fn evidence(
    root: &SymbolHit,
    target: &CandidateTarget,
    channel: Channel,
    rank: usize,
    ambiguity: usize,
    generic: bool,
) -> Evidence {
    let base = if generic { 0.5 } else { 1.0 };
    let weight = base / f64::from(u32::try_from(ambiguity.max(1)).unwrap_or(u32::MAX));
    Evidence {
        channel,
        term: None,
        via: Some(root.qualified_name.clone()),
        certainty: target.certainty,
        resolution: Some(target.resolution),
        rank,
        generic,
        identity: false,
        exact_name: false,
        weight: (weight * 1e6).round() / 1e6,
    }
}

fn same_definition(root: &SymbolHit, other: &SymbolHit) -> bool {
    other.path == root.path && other.byte_range == root.byte_range
}

/// Call sites that may reach exactly `root`, least ambiguous first.
pub(crate) fn caller_seeds(report: &CallReport, root: &SymbolHit, generic: bool) -> Linked {
    let CallResults::Callers(groups) = &report.results else {
        return Linked::default();
    };
    let mut links: Vec<_> = groups
        .iter()
        .flat_map(|group| &group.links)
        .filter_map(|link| {
            std::iter::once(&link.target)
                .chain(&link.other_targets)
                .find(|target| same_definition(root, &target.definition))
                .map(|target| (link, target))
        })
        .collect();
    links.sort_by_key(|(link, _)| link.ambiguity.count);
    let total = links.len();
    links.retain(|(link, _)| link.ambiguity.count <= MAX_LINK_AMBIGUITY);
    let skipped_generic = total - links.len();
    let seeds = links
        .into_iter()
        .take(LINKS_PER_HIT)
        .enumerate()
        .map(|(index, (link, target))| Seed {
            path: link.site.path.clone(),
            hash: link.site.provenance.file_hash,
            extractor: link.site.provenance.extractor.clone(),
            anchor: Anchor::Span(link.site.name_range),
            evidence: evidence(
                root,
                target,
                Channel::Callers,
                index + 1,
                link.ambiguity.count,
                generic,
            ),
        })
        .collect();
    Linked {
        seeds,
        skipped_generic,
    }
}

/// Candidate definitions called directly from `root`, least ambiguous first. A call with an
/// explicit path qualifier (`HashSet::new()`) only reaches definitions in the container it
/// names, by the same rule `rhumbly callers` applies.
pub(crate) fn callee_seeds(report: &CallReport, root: &SymbolHit, generic: bool) -> Linked {
    let CallResults::Callees(callees) = &report.results else {
        return Linked::default();
    };
    let mut entries: Vec<_> = callees
        .iter()
        .filter(|callee| same_definition(root, &callee.definition))
        .collect();
    entries.sort_by_key(|callee| callee.total.count);
    let total = entries.len();
    entries.retain(|callee| callee.total.count <= MAX_LINK_AMBIGUITY);
    let skipped_generic = total - entries.len();
    let mut seen = BTreeSet::new();
    let targets = entries.into_iter().flat_map(|callee| {
        callee
            .targets
            .iter()
            .filter(move |target| {
                target.certainty != Certainty::Candidate
                    || qualifier_allows(callee, &target.definition)
            })
            .map(move |target| (callee.total.count, target))
    });
    let seeds = targets
        .filter(|(_, target)| {
            let hit = &target.definition;
            seen.insert((hit.path.clone(), hit.byte_range.start()))
        })
        .take(LINKS_PER_HIT)
        .enumerate()
        .map(|(index, (ambiguity, target))| {
            let hit = &target.definition;
            Seed {
                path: hit.path.clone(),
                hash: hit.provenance.file_hash,
                extractor: hit.provenance.extractor.clone(),
                anchor: Anchor::Definition(Box::new(hit.clone())),
                evidence: evidence(
                    root,
                    target,
                    Channel::Callees,
                    index + 1,
                    ambiguity,
                    generic,
                ),
            }
        })
        .collect();
    Linked {
        seeds,
        skipped_generic,
    }
}

/// Whether the call site's explicit path qualifier admits `hit`'s container.
fn qualifier_allows(callee: &Callee, hit: &SymbolHit) -> bool {
    path_qualifier_allows(
        callee.site.receiver,
        callee.site.qualifier.as_deref(),
        hit.qualified_name
            .rsplit_once('.')
            .map(|(container, _)| container),
        hit.language == Language::Php,
    )
}
