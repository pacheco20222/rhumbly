//! Calls of a queried name that no link reports, whether the receiver is unknown or the
//! evidence does not fit.

use super::{DefinitionCount, UnlinkedCall, UnlinkedCalls, cost, state::State};
use rhumbly_core::RelativePath;
use rhumbly_store::CallReference;
use std::collections::BTreeSet;

const EXAMPLES: usize = 3;

type Site = (RelativePath, u64);

#[derive(Default)]
pub(super) struct Unlinked {
    sites: BTreeSet<Site>,
    linked: BTreeSet<Site>,
    missed: BTreeSet<Site>,
    elsewhere: BTreeSet<Site>,
    examples: Vec<CallReference>,
}

fn site(row: &CallReference) -> Site {
    (row.path.clone(), row.reference.name_range.start())
}

impl State<'_, '_> {
    pub(super) fn note_linked(&mut self, row: &CallReference) {
        self.unlinked.linked.insert(site(row));
    }

    pub(super) fn note_linked_at(&mut self, path: &RelativePath, name_start: u64) {
        self.unlinked.linked.insert((path.clone(), name_start));
    }

    /// A call that evidence ties to a definition that was not queried.
    pub(super) fn note_elsewhere(&mut self, row: &CallReference) {
        self.unlinked.elsewhere.insert(site(row));
    }

    pub(super) fn note_missed(&mut self, row: &CallReference) {
        self.unlinked.missed.insert(site(row));
    }

    /// Whether the call is already sorted, so it needs no second look.
    pub(super) fn seen_missed(&self, row: &CallReference) -> bool {
        let site = site(row);
        let unlinked = &self.unlinked;
        [&unlinked.missed, &unlinked.linked, &unlinked.elsewhere]
            .iter()
            .any(|sites| sites.contains(&site))
    }

    /// Calls of a queried name that no queried definition gets and no evidence ties elsewhere.
    /// Calls with an unknown receiver are counted by `unlinked_calls` instead.
    pub(super) fn calls_not_linked(&self, at_least: bool) -> DefinitionCount {
        let unlinked = &self.unlinked;
        let count = unlinked
            .missed
            .iter()
            .filter(|site| !unlinked.linked.contains(*site) && !unlinked.sites.contains(*site))
            .count();
        DefinitionCount { count, at_least }
    }

    pub(super) fn note_unknown_receiver(&mut self, row: &CallReference) {
        let site = site(row);
        if self.unlinked.sites.insert(site) && self.unlinked.examples.len() < EXAMPLES {
            self.unlinked.examples.push(row.clone());
        }
    }

    /// `at_least` says that some rows were never examined.
    pub(super) fn unlinked_calls(&mut self, at_least: bool) -> UnlinkedCalls {
        let unlinked = std::mem::take(&mut self.unlinked);
        let mut examples = Vec::new();
        for row in &unlinked.examples {
            let Some((site, _)) = self.reference(row) else {
                continue;
            };
            let call = UnlinkedCall {
                path: site.path,
                line: site.line,
                column: site.column,
            };
            if self
                .pack
                .detail(cost::unlinked_call(self.request.format, &call))
            {
                examples.push(call);
            }
        }
        UnlinkedCalls {
            count: DefinitionCount {
                count: unlinked.sites.len(),
                at_least,
            },
            examples,
        }
    }
}
