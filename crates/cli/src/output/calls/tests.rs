#![allow(clippy::expect_used)]

#[path = "tests_budget.rs"]
pub(super) mod budget;
#[path = "tests_budget_ratio.rs"]
mod budget_ratio;
#[path = "tests_grouped.rs"]
mod grouped;

use crate::output::{Output, OutputFormat, escaped};
use rhumbly_core::{
    ByteRange, Certainty, ContentHash, Freshness, Language, ReceiverKind, ReferenceKind,
    RelativePath, Revision, SymbolKind,
};
use rhumbly_search::{
    BudgetFormat, Skipped,
    calls::{
        CallLimits, CallPath, CallQuery, CallReport, CallRequest, CallResults, CallSite, Callee,
        CallerGroup, CallerLink, CandidateTarget, CompactCalleesBudget, CompactCallersBudget,
        CompactRefsBudget, DefinitionCount, Enclosing, PathStep, callee_cost, caller_cost,
        definition_cost, link_cost, path_cost, site_cost, step_cost, target_cost,
    },
    symbols::{SymbolHit, SymbolProvenance},
};
use rhumbly_store::ObservationList;
use std::{borrow::Cow, collections::BTreeMap, time::Duration};

/// Text that expands in JSON (`\u0001`, `\"`) and in compact output (`\u{e0001}`).
pub(super) const AWKWARD: &str = "\u{1}\"\u{e0001}\u{7f}";

fn provenance() -> SymbolProvenance {
    SymbolProvenance {
        revision: Some(Revision::new("f".repeat(64)).expect("revision")),
        file_hash: ContentHash::new([0xff; 32]),
        extractor: format!("{AWKWARD}rhumbly.treesitter.csharp/5"),
        certainty: Certainty::Explicit,
    }
}

pub(super) fn definition() -> SymbolHit {
    let range = ByteRange::new(u64::MAX - 1, u64::MAX).expect("range");
    SymbolHit {
        path: RelativePath::new("dir/Worst.cs").expect("path"),
        kind: SymbolKind::Constructor,
        name: AWKWARD.repeat(3),
        qualified_name: AWKWARD.repeat(6),
        language: Language::CSharp,
        line: u64::MAX,
        column: u64::MAX,
        byte_range: range,
        name_range: range,
        snippet: None,
        source: None,
        signature: AWKWARD.repeat(40),
        provenance: provenance(),
    }
}

pub(super) fn site(receiver: ReceiverKind) -> CallSite {
    let range = ByteRange::new(u64::MAX - 1, u64::MAX).expect("range");
    CallSite {
        path: RelativePath::new("dir/Worst.cs").expect("path"),
        language: Language::CSharp,
        kind: ReferenceKind::Call,
        name: AWKWARD.repeat(3),
        receiver,
        receiver_type: (receiver == ReceiverKind::Expression).then(|| AWKWARD.repeat(4)),
        qualifier: Some(AWKWARD.repeat(4)),
        line: u64::MAX,
        column: u64::MAX,
        range,
        name_range: range,
        snippet: AWKWARD.repeat(60),
        enclosing: Some(Enclosing {
            kind: SymbolKind::Constructor,
            qualified_name: AWKWARD.repeat(6),
        }),
        provenance: provenance(),
    }
}

pub(super) fn target() -> CandidateTarget {
    CandidateTarget {
        definition: definition(),
        certainty: Certainty::Inferred,
        resolution: "receiver_type",
        resolver: Cow::Borrowed("rhumbly.receivertype/1"),
    }
}

pub(super) fn report(roots: Vec<SymbolHit>, results: CallResults) -> CallReport {
    CallReport {
        generation: i64::MAX,
        revision: None,
        freshness: Freshness::Fresh,
        worktree_notice: None,
        roots,
        results,
        text_matches: Vec::new(),
        base_declarations: Default::default(),
        unknown_names: Vec::new(),
        endpoints: Vec::new(),
        unlinked_calls: Default::default(),
        calls_not_linked: Default::default(),
        uncalled_type: None,
        coverage: BTreeMap::new(),
        missing_extractions: 0,
        partial_extractions: 0,
        skipped: Skipped::default(),
        truncation_reason: None,
        omitted_results: 0,
        total_results: DefinitionCount {
            count: 1,
            at_least: false,
        },
        cut_targets: 0,
        cut_roots: 0,
        omitted_paths: 0,
        truncation_reasons: Default::default(),
        frontier_unexpanded: false,
        budget_used: 0,
        index_dir: std::path::PathBuf::new(),
    }
}

pub(super) fn request(operation: CallQuery) -> CallRequest {
    CallRequest {
        query: "x".to_owned(),
        operation,
        language: None,
        ignore_case: false,
        limit: 1,
        budget_bytes: 1,
        format: BudgetFormat::Json,
        all_candidates: true,
        snippet: false,
        strict: false,
        timeout: Duration::from_secs(1),
        limits: CallLimits::default(),
    }
}

pub(super) fn render(format: OutputFormat, request: &CallRequest, report: &CallReport) -> String {
    render_candidates(format, request, report, false)
}

pub(super) fn render_candidates(
    format: OutputFormat,
    request: &CallRequest,
    report: &CallReport,
    all_candidates: bool,
) -> String {
    let mut output = Output::new(Vec::new(), format);
    output
        .calls(
            request,
            report,
            &ObservationList {
                observations: Vec::new(),
                truncated: false,
            },
            all_candidates,
        )
        .expect("render report");
    String::from_utf8(output.into_writer()).expect("utf-8 output")
}

/// Bytes of a top-level pretty JSON array, or of a single-line one in jsonl.
fn array_bytes(json: &str, key: &str, pretty: bool) -> usize {
    let (open, close) = if pretty {
        (format!("\n  \"{key}\": ["), "\n  ]")
    } else {
        (format!("\"{key}\":["), "],\"")
    };
    let start = json.find(&open).map_or(0, |at| at + open.len() - 1);
    let rest = &json[start..];
    let end = rest.find(close).map_or(0, |at| at + close.len() - 1);
    end + 1 - usize::from(!pretty)
}

/// Asserts the charge for each format covers what that format prints for the same report.
fn assert_cost_covers(
    request: &CallRequest,
    report: &CallReport,
    keys: &[&str],
    charge: impl Fn(BudgetFormat, bool) -> usize,
) {
    for all_candidates in [false, true] {
        let text = |format| render_candidates(format, request, report, all_candidates);
        let arrays = |json: String, pretty: bool| -> usize {
            keys.iter().map(|key| array_bytes(&json, key, pretty)).sum()
        };
        let compact = text(OutputFormat::Compact);
        let compact_bytes = compact.rsplit_once("\n-- ").expect("footer").0.len() + 1;
        for (format, printed) in [
            (BudgetFormat::Compact, compact_bytes),
            (BudgetFormat::Json, arrays(text(OutputFormat::Json), true)),
            (
                BudgetFormat::Jsonl,
                arrays(text(OutputFormat::Jsonl), false),
            ),
        ] {
            let charged = charge(format, all_candidates);
            assert!(
                printed <= charged,
                "{format:?} all_candidates {all_candidates}: {printed} > {charged}"
            );
        }
    }
}

/// A receiver-backed link, and a name match, which output groups by call site.
const RESOLUTIONS: [&str; 2] = ["receiver_type", "name_match"];

pub(super) fn target_resolved(resolution: &'static str) -> CandidateTarget {
    CandidateTarget {
        certainty: match resolution {
            "name_match" => Certainty::Candidate,
            _ => Certainty::Inferred,
        },
        resolution,
        ..target()
    }
}

#[test]
fn site_cost_bounds_every_format_of_a_refs_entry() {
    for receiver in [ReceiverKind::Expression, ReceiverKind::SuperLike] {
        let report = report(Vec::new(), CallResults::Refs(vec![site(receiver)]));
        assert_cost_covers(
            &request(CallQuery::Refs { qualifier: None }),
            &report,
            &["results"],
            |format, _| match format {
                BudgetFormat::Compact => CompactRefsBudget::new(false).cost(&site(receiver)),
                _ => site_cost(format, &site(receiver)),
            },
        );
    }
}

#[test]
fn link_cost_bounds_every_format_of_a_caller_group() {
    for resolution in RESOLUTIONS {
        let link = || CallerLink {
            site: site(ReceiverKind::Expression),
            target: target_resolved(resolution),
            ambiguity: DefinitionCount {
                count: usize::MAX,
                at_least: true,
            },
            other_targets: Vec::new(),
            depth: usize::MAX,
        };
        let group = CallerGroup {
            caller: Some(definition()),
            links: vec![link()],
        };
        let report = report(vec![definition()], CallResults::Callers(vec![group]));
        assert_cost_covers(
            &request(CallQuery::Callers { depth: 3 }),
            &report,
            &["targets", "results"],
            |format, all_candidates| {
                let root = definition();
                let caller = definition();
                match format {
                    BudgetFormat::Compact => {
                        definition_cost(format, &root)
                            + CompactCallersBudget::new(
                                std::slice::from_ref(&root),
                                3,
                                all_candidates,
                                false,
                            )
                            .cost(&link(), Some(&caller))
                    }
                    _ => {
                        definition_cost(format, &root)
                            + caller_cost(format, &caller)
                            + link_cost(format, &link(), Some(&caller))
                    }
                }
            },
        );
    }
}

#[test]
fn callee_cost_bounds_every_format_of_a_callee_with_a_target() {
    let total = DefinitionCount {
        count: usize::MAX,
        at_least: true,
    };
    for resolution in RESOLUTIONS {
        let make = || Callee {
            definition: definition(),
            site: site(ReceiverKind::Expression),
            targets: vec![target_resolved(resolution)],
            total,
            unresolved: false,
            targets_excluded_stale: usize::MAX,
            targets_excluded_narrowing: usize::MAX,
            certainty: Certainty::Candidate,
        };
        let rep = report(vec![definition()], CallResults::Callees(vec![make()]));
        assert_cost_covers(
            &request(CallQuery::Callees),
            &rep,
            &["definitions", "results"],
            |fmt, all| {
                let (def, c) = (definition(), make());
                definition_cost(fmt, &def)
                    + if fmt == BudgetFormat::Compact {
                        CompactCalleesBudget::new(all, false).cost(&c)
                    } else {
                        callee_cost(fmt, &c.site, &def) + target_cost(fmt, &c.targets[0])
                    }
            },
        );
    }
}

#[test]
fn step_cost_bounds_every_format_of_a_path() {
    let path = CallPath {
        start: definition(),
        steps: vec![PathStep {
            site: site(ReceiverKind::Expression),
            target: target(),
        }],
    };
    let operation = CallQuery::Path {
        to: String::new(),
        max_depth: 1,
    };
    let report = report(Vec::new(), CallResults::Path(Some(Box::new(path))));
    assert_cost_covers(&request(operation), &report, &["results"], |format, _| {
        path_cost(format, &definition())
            + step_cost(format, &site(ReceiverKind::Expression), &target())
    });
}

#[test]
fn callees_group_name_candidates_and_all_candidates_restores_full_list() {
    let mut candidates = Vec::new();
    for _ in 0..8 {
        let mut candidate = target();
        candidate.certainty = Certainty::Candidate;
        candidate.resolution = "name_match";
        candidates.push(candidate);
    }
    let callee = Callee {
        definition: definition(),
        site: site(ReceiverKind::Expression),
        targets: candidates,
        total: DefinitionCount {
            count: 8,
            at_least: false,
        },
        unresolved: false,
        targets_excluded_stale: 0,
        targets_excluded_narrowing: 0,
        certainty: Certainty::Candidate,
    };
    let report = report(Vec::new(), CallResults::Callees(vec![callee]));
    let request = request(CallQuery::Callees);
    let grouped: serde_json::Value =
        serde_json::from_str(&render(OutputFormat::Jsonl, &request, &report)).expect("jsonl");
    assert_eq!(
        grouped["results"][0]["candidate_group"]["candidate_count"]["count"],
        8
    );
    assert_eq!(
        grouped["results"][0]["candidate_group"]["sample"]
            .as_array()
            .expect("sample")
            .len(),
        3
    );
    assert!(
        grouped["results"][0]["targets"]
            .as_array()
            .expect("targets")
            .is_empty()
    );

    let full: serde_json::Value = serde_json::from_str(&render_candidates(
        OutputFormat::Jsonl,
        &request,
        &report,
        true,
    ))
    .expect("jsonl");
    assert_eq!(
        full["results"][0]["targets"]
            .as_array()
            .expect("targets")
            .len(),
        8
    );
    assert!(full["results"][0]["candidate_group"].is_null());
}

#[test]
fn compact_escapes_candidate_target_resolver() {
    let mut resolver_target = target();
    resolver_target.certainty = Certainty::VerifiedStatic;
    resolver_target.resolver = Cow::Owned(format!("{AWKWARD}rhumbly.scip/1"));
    let callee = Callee {
        definition: definition(),
        site: site(ReceiverKind::Expression),
        targets: vec![resolver_target],
        total: DefinitionCount {
            count: 1,
            at_least: false,
        },
        unresolved: false,
        targets_excluded_stale: 0,
        targets_excluded_narrowing: 0,
        certainty: Certainty::Inferred,
    };
    let report = report(vec![definition()], CallResults::Callees(vec![callee]));
    let compact = render(OutputFormat::Compact, &request(CallQuery::Callees), &report);
    assert!(compact.contains(&escaped(&format!("{AWKWARD}rhumbly.scip/1"))));
    assert!(!compact.contains('\u{1}'));
    assert!(!compact.contains('\u{e0001}'));
}

#[test]
fn output_len_is_the_larger_of_the_json_and_compact_escape_of_each_character() {
    for character in [
        'a',
        '"',
        '\\',
        '\n',
        '\u{1}',
        '\u{7f}',
        '\u{e9}',
        '\u{200b}',
        '\u{e0001}',
        '\u{1f600}',
    ] {
        let text = character.to_string();
        let json = serde_json::to_string(&text).expect("serialize").len() - 2;
        assert_eq!(
            rhumbly_search::calls::output_len(&text),
            json.max(escaped(&text).len()),
            "{character:?}"
        );
    }
}
