//! Which of the ranked dependents `--limit` keeps.
//!
//! For `tests --affected` the limit counts tests only. For `impact`, tests and other dependents
//! share it, and ordinary callers cannot take more than their half while tests are waiting.

use super::Node;
use crate::{
    deadline::Deadline,
    impact::{
        Dependent, ImpactReport, Presentation, TestReason,
        markers::{MarkerCache, test_path},
    },
    symbols::SymbolHit,
};
use rhumbly_core::Certainty;
use std::collections::BTreeMap;

type Ranked = (Dependent, Option<TestReason>);

pub(super) fn add_ranked<'a>(
    ranked: Vec<(Dependent, Option<&'a SymbolHit>)>,
    mut markers: MarkerCache<'a>,
    deadline: Deadline,
    limit: usize,
    output: &mut ImpactReport,
) -> bool {
    for (_, caller) in &ranked {
        if let Some(hit) = caller {
            markers.register(hit);
        }
    }
    let mut found_marker = false;
    let direct: BTreeMap<Node, _> = output
        .dependents
        .iter()
        .map(|item| (dependent_node(item), item.key))
        .collect();
    let mut found = Vec::new();
    for (dependent, caller) in ranked {
        if deadline.expired() {
            break;
        }
        if let Some(&index) = direct.get(&dependent_node(&dependent)) {
            output.dependents[index]
                .impact_paths
                .extend(dependent.impact_paths);
            continue;
        }
        let marker = caller.is_some_and(|hit| markers.marked(hit, output));
        let reason = if marker {
            Some(TestReason::Marker)
        } else {
            test_path(&dependent.path).then_some(TestReason::Path)
        };
        found_marker |= marker;
        found.push((dependent, reason));
    }
    admit(found, limit, output);
    found_marker
}

fn admit(found: Vec<Ranked>, limit: usize, output: &mut ImpactReport) {
    let tests_only = matches!(output.presentation, Presentation::Affected(_));
    let (mut tests, mut others) = shares(&found, limit, tests_only, output);
    for (dependent, reason) in found {
        if tests_only && reason.is_none() {
            note_uncertain(&dependent, output);
            continue;
        }
        let share = if reason.is_some() {
            &mut tests
        } else {
            &mut others
        };
        if *share == 0 {
            output.truncate("dependents_limit");
            output.omitted_dependents += 1;
            output.omitted_tests += usize::from(reason.is_some());
        } else {
            *share -= 1;
            output.dependent(dependent, reason);
        }
    }
}

/// How many tests and how many other dependents still fit.
fn shares(
    found: &[Ranked],
    limit: usize,
    tests_only: bool,
    output: &ImpactReport,
) -> (usize, usize) {
    let slots = limit.saturating_sub(output.dependents.len());
    if tests_only {
        return (slots, 0);
    }
    let tests = found.iter().filter(|(_, reason)| reason.is_some()).count();
    let others = found.len() - tests;
    let tests = tests.min(slots.saturating_sub(others).max(slots / 2));
    (tests, slots - tests)
}

/// A dependent that is not listed still decides whether the listed tests are enough.
fn note_uncertain(dependent: &Dependent, output: &mut ImpactReport) {
    if dependent
        .impact_paths
        .iter()
        .any(|path| matches!(path.certainty, Certainty::Inferred | Certainty::Unresolved))
    {
        output
            .test_recommendation
            .require_full_suite("uncertain_call_paths");
    }
}

fn dependent_node(dependent: &Dependent) -> Node {
    let range = dependent.provenance.byte_range;
    (
        dependent.path.clone(),
        dependent.provenance.file_hash.clone(),
        range.start,
        range.end,
    )
}
