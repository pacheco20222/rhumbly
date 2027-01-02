use super::{AWKWARD, definition, render_candidates, report, request, site};
use crate::output::OutputFormat;
use proptest::prelude::*;
use rhumbly_core::{ByteRange, Certainty, ReceiverKind, RelativePath, SymbolKind};
use rhumbly_search::{
    BudgetFormat,
    calls::{
        CallQuery, CallResults, CallSite, CallerGroup, CallerLink, CandidateTarget,
        CompactCallersBudget, CompactRefsBudget, DefinitionCount, Enclosing, definition_cost,
    },
    symbols::SymbolHit,
};
use std::borrow::Cow;

pub(in crate::output::calls) fn printed_body_bytes(compact: &str) -> usize {
    match compact.rsplit_once("\n-- ") {
        Some((head, _)) => head.len() + 1,
        None => 0,
    }
}

pub(in crate::output::calls) fn make_def(idx: usize, awkward: bool) -> SymbolHit {
    let mut def = definition();
    let suffix = if awkward { AWKWARD } else { "" };
    def.path = RelativePath::new(format!("src/mod_{idx}/def_{idx}{suffix}.rs")).expect("path");
    def.qualified_name = format!("Type{idx}{suffix}.method");
    def.line = (idx as u64 + 1) * 10;
    def.column = 5;
    def.byte_range = ByteRange::new(def.line * 10, def.line * 10 + 4).expect("range");
    def
}

pub(super) fn make_caller_def(file_path: &str, name: &str, ordinal: u64) -> SymbolHit {
    let mut def = definition();
    def.path = RelativePath::new(file_path).expect("path");
    def.qualified_name = name.to_owned();
    def.line = ordinal + 1;
    def.column = 1;
    def.byte_range = ByteRange::new(ordinal * 10, ordinal * 10 + 4).expect("range");
    def
}

pub(in crate::output::calls) fn make_site(
    file_path: &str,
    callee: &str,
    pos: (u64, u64, u64),
    enclosing: Option<&str>,
    certainty: Certainty,
    snippet: &str,
) -> CallSite {
    let (line, col, range_start) = pos;
    let mut s = site(ReceiverKind::Expression);
    s.path = RelativePath::new(file_path).expect("path");
    s.name = callee.to_owned();
    s.line = line;
    s.column = col;
    s.range = ByteRange::new(range_start, range_start + 5).expect("range");
    s.name_range = s.range;
    s.snippet = snippet.to_owned();
    s.enclosing = enclosing.map(|name| Enclosing {
        kind: SymbolKind::Method,
        qualified_name: name.to_owned(),
    });
    s.provenance.certainty = certainty;
    s
}

pub(in crate::output::calls) fn make_target(def: SymbolHit, evidence_kind: u8) -> CandidateTarget {
    let (certainty, resolution, resolver): (Certainty, &'static str, Cow<'static, str>) =
        match evidence_kind % 6 {
            0 => (
                Certainty::Inferred,
                "receiver_type",
                Cow::Borrowed("rhumbly.receivertype/2"),
            ),
            1 => (
                Certainty::Inferred,
                "own_type",
                Cow::Borrowed("rhumbly.owntype/2"),
            ),
            2 => (
                Certainty::VerifiedStatic,
                "scip",
                Cow::Owned(format!("scip{AWKWARD}/1")),
            ),
            3 => (
                Certainty::Inferred,
                "same_file",
                Cow::Borrowed("rhumbly.plaincall/1"),
            ),
            _ => (
                Certainty::Candidate,
                "name_match",
                Cow::Borrowed("rhumbly.namematch/1"),
            ),
        };
    CandidateTarget {
        definition: def,
        certainty,
        resolution,
        resolver,
    }
}

#[derive(Clone, Debug)]
struct LinkSpec {
    file_idx: usize,
    is_test: bool,
    awkward_path: bool,
    callee_idx: usize,
    target_idx: usize,
    evidence_kind: u8,
    depth: usize,
    line: u64,
    col: u64,
    site_slot: u64,
    ambiguity: usize,
    at_least: bool,
    awkward_snippet: bool,
}

fn link_spec_strategy() -> impl Strategy<Value = LinkSpec> {
    (
        (
            0usize..6,
            any::<bool>(),
            any::<bool>(),
            0usize..3,
            0usize..8,
            0u8..6,
        ),
        (
            1usize..=3,
            prop_oneof![1u64..200, Just(u64::MAX)],
            1u64..80,
            0u64..12,
            prop_oneof![Just(1usize), Just(4usize), Just(usize::MAX)],
            any::<bool>(),
            any::<bool>(),
        ),
    )
        .prop_map(|(a, b)| LinkSpec {
            file_idx: a.0,
            is_test: a.1,
            awkward_path: a.2,
            callee_idx: a.3,
            target_idx: a.4,
            evidence_kind: a.5,
            depth: b.0,
            line: b.1,
            col: b.2,
            site_slot: b.3,
            ambiguity: b.4,
            at_least: b.5,
            awkward_snippet: b.6,
        })
}

/// One call has one name, position, snippet and enclosing definition. Specs of the same site
/// therefore take them from the first one and differ only in the link.
fn share_sites(specs: &mut [LinkSpec]) {
    for later in 1..specs.len() {
        let (known, rest) = specs.split_at_mut(later);
        let spec = &mut rest[0];
        let first = known.iter().find(|first| {
            (
                first.is_test,
                first.file_idx,
                first.awkward_path,
                first.site_slot,
            ) == (
                spec.is_test,
                spec.file_idx,
                spec.awkward_path,
                spec.site_slot,
            )
        });
        if let Some(first) = first {
            spec.callee_idx = first.callee_idx;
            (spec.line, spec.col) = (first.line, first.col);
            spec.awkward_snippet = first.awkward_snippet;
        }
    }
}

fn build_link(
    spec: &LinkSpec,
    defs: &[SymbolHit],
    requested_depth: usize,
) -> (Option<SymbolHit>, CallerLink) {
    let path = if spec.is_test {
        format!(
            "tests/file_{}{}_test.rs",
            spec.file_idx,
            if spec.awkward_path { "\u{1}" } else { "" }
        )
    } else {
        format!(
            "src/file_{}{}.rs",
            spec.file_idx,
            if spec.awkward_path { "\u{1}" } else { "" }
        )
    };
    // One call has one enclosing definition, so the site decides the caller.
    let caller = (!spec.site_slot.is_multiple_of(5)).then(|| {
        let c = (spec.site_slot % 5) as usize;
        let name = format!("Caller{c}{}.run", if c == 1 { AWKWARD } else { "" });
        make_caller_def(&path, &name, c as u64)
    });
    let callee = ["post", "save", "step"][spec.callee_idx % 3];
    let snip = if spec.awkward_snippet {
        format!("\tcall({AWKWARD});\n")
    } else {
        format!("    obj.{callee}({});", spec.site_slot)
    };
    let depth = spec.depth.min(requested_depth);
    let call_site = make_site(
        &path,
        callee,
        (spec.line, spec.col, spec.site_slot * 10),
        caller.as_ref().map(|c| c.qualified_name.as_str()),
        Certainty::Explicit,
        &snip,
    );
    let link = CallerLink {
        site: call_site,
        target: make_target(defs[spec.target_idx].clone(), spec.evidence_kind),
        ambiguity: DefinitionCount {
            count: spec.ambiguity,
            at_least: spec.at_least,
        },
        other_targets: Vec::new(),
        depth,
    };
    (caller, link)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn compact_callers_charge_covers_printed_bytes_in_any_order_within_a_depth(
        root_count in 0usize..=5,
        requested_depth in 1usize..=3,
        all_candidates in any::<bool>(),
        snippet in any::<bool>(),
        mut specs in prop::collection::vec(link_spec_strategy(), 1..=32),
    ) {
        share_sites(&mut specs);
        let defs: Vec<SymbolHit> = (0..8).map(|i| make_def(i, i == 7)).collect();
        let roots: Vec<SymbolHit> = defs.iter().take(root_count).cloned().collect();
        let mut flat = Vec::with_capacity(specs.len());
        let mut groups = Vec::with_capacity(specs.len());
        for spec in &specs {
            let (caller, link) = build_link(spec, &defs, requested_depth);
            flat.push(build_link(spec, &defs, requested_depth));
            groups.push(CallerGroup { caller, links: vec![link] });
        }
        let mut req = request(CallQuery::Callers { depth: requested_depth });
        req.all_candidates = all_candidates;
        req.snippet = snippet;
        let rep = report(roots.clone(), CallResults::Callers(groups));
        let compact = render_candidates(OutputFormat::Compact, &req, &rep, all_candidates);
        let printed = printed_body_bytes(&compact);
        let roots_charge: usize = roots
            .iter()
            .map(|r| definition_cost(BudgetFormat::Compact, r))
            .sum();

        for reversed in [false, true] {
            let mut budget =
                CompactCallersBudget::new(&roots, requested_depth, all_candidates, snippet);
            let mut charged = roots_charge;
            let mut order: Vec<usize> = if reversed {
                (0..flat.len()).rev().collect()
            } else {
                (0..flat.len()).collect()
            };
            // The traversal is breadth-first, so depths never decrease.
            order.sort_by_key(|&idx| flat[idx].1.depth);
            for idx in order {
                let (caller, link) = &flat[idx];
                charged += budget.cost(link, caller.as_ref());
                budget.record(link, caller.as_ref());
            }
            prop_assert!(
                printed <= charged,
                "reversed={reversed} roots={root_count} depth={requested_depth} all_candidates={all_candidates} snippet={snippet} printed={printed} > charged={charged}\n{compact}"
            );
        }
    }

    #[test]
    fn compact_refs_charge_covers_printed_bytes_in_any_order(
        snippet in any::<bool>(),
        entries in prop::collection::vec(
            (
                0usize..6,
                any::<bool>(),
                any::<bool>(),
                prop::option::of(0usize..4),
                any::<bool>(),
                any::<bool>(),
                prop_oneof![1u64..200, Just(u64::MAX)],
                1u64..80,
                any::<bool>(),
            ),
            1..=28,
        ),
    ) {
        let mut sites = Vec::with_capacity(entries.len());
        for (idx, &(file_idx, is_test, awkward_path, caller_idx, awkward_caller, verified, line, col, awkward_snip)) in entries.iter().enumerate() {
            let path = if is_test {
                format!("tests/f{file_idx}{}_test.rs", if awkward_path { "\u{1}" } else { "" })
            } else {
                format!("src/f{file_idx}{}.rs", if awkward_path { "\u{1}" } else { "" })
            };
            let caller = caller_idx.map(|c| {
                format!("Fn{c}{}", if awkward_caller { AWKWARD } else { "" })
            });
            let snip = if awkward_snip {
                format!("\tcall({AWKWARD});\n")
            } else {
                format!("    call({idx});")
            };
            let certainty = if verified { Certainty::VerifiedStatic } else { Certainty::Explicit };
            sites.push(make_site(&path, "call", (line, col, idx as u64 * 10), caller.as_deref(), certainty, &snip));
        }
        let mut req = request(CallQuery::Refs { qualifier: None });
        req.snippet = snippet;
        let rep = report(Vec::new(), CallResults::Refs(sites));
        let compact = render_candidates(OutputFormat::Compact, &req, &rep, false);
        let printed = printed_body_bytes(&compact);
        let CallResults::Refs(ref sites) = rep.results else {
            unreachable!();
        };

        for reversed in [false, true] {
            let mut budget = CompactRefsBudget::new(snippet);
            let mut charged = 0usize;
            let order: Vec<usize> = if reversed {
                (0..sites.len()).rev().collect()
            } else {
                (0..sites.len()).collect()
            };
            for idx in order {
                charged += budget.cost(&sites[idx]);
                budget.record(&sites[idx]);
            }
            prop_assert!(
                printed <= charged,
                "refs reversed={reversed} snippet={snippet} printed={printed} > charged={charged}\n{compact}"
            );
        }
    }
}
