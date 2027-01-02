#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

mod common;

use common::indexed;
use rhumbly_core::SymbolKind;
use rhumbly_search::{
    BudgetFormat, DEFAULT_BUDGET_BYTES, DEFAULT_TIMEOUT, SearchMode, TruncationReason,
    calls::{
        CallLimits, CallQuery, CallReport, CallRequest, CallResults, CallSite, Callee, CallerGroup,
        find_calls,
    },
    search,
    symbols::{SymbolRequest, find_symbols},
};
use std::{fmt::Write as _, fs, path::Path, time::Duration};

fn request(query: &str, operation: CallQuery) -> CallRequest {
    CallRequest {
        query: query.to_owned(),
        operation,
        language: None,
        ignore_case: false,
        limit: 50,
        budget_bytes: DEFAULT_BUDGET_BYTES,
        format: BudgetFormat::Json,
        all_candidates: true,
        snippet: false,
        strict: false,
        timeout: DEFAULT_TIMEOUT,
        limits: CallLimits::default(),
    }
}

fn run(root: &Path, request: &CallRequest) -> CallReport {
    find_calls(root, request).expect("run call query")
}

fn groups(report: &CallReport) -> &[CallerGroup] {
    match &report.results {
        CallResults::Callers(groups) => groups,
        _ => &[],
    }
}

fn sites(report: &CallReport) -> &[CallSite] {
    match &report.results {
        CallResults::Refs(sites) => sites,
        _ => &[],
    }
}

fn callees(report: &CallReport) -> &[Callee] {
    match &report.results {
        CallResults::Callees(calls) => calls,
        _ => &[],
    }
}

fn callers_source(count: usize) -> String {
    let mut source = String::from("fn target() {}\n");
    for index in 0..count {
        writeln!(source, "fn caller{index}() {{ target(); }}").expect("append caller");
    }
    source
}

#[test]
fn an_expired_deadline_stops_every_read_command_with_query_timeout() {
    let source = callers_source(3);
    let workspace = indexed(&[("a.rs", source.as_bytes())]);
    let expired = Duration::ZERO;

    for operation in [
        CallQuery::Refs { qualifier: None },
        CallQuery::Callers { depth: 2 },
        CallQuery::Callees,
    ] {
        let query = if matches!(operation, CallQuery::Callees) {
            "caller0"
        } else {
            "target"
        };
        let mut timed = request(query, operation);
        timed.timeout = expired;
        let report = run(workspace.path(), &timed);
        assert_eq!(report.truncation_reason, Some("query_timeout"));
        assert!(report.truncation_reasons.contains("query_timeout"));
        let empty = match &report.results {
            CallResults::Refs(sites) => sites.is_empty(),
            CallResults::Callers(groups) => groups.is_empty(),
            CallResults::Callees(calls) => calls.is_empty(),
            CallResults::Path(path) => path.is_none(),
        };
        assert!(empty);
    }

    let symbols = find_symbols(
        workspace.path(),
        &SymbolRequest {
            query: "target".to_owned(),
            kinds: Vec::new(),
            language: None,
            ignore_case: false,
            limit: 10,
            budget_bytes: DEFAULT_BUDGET_BYTES,
            format: BudgetFormat::Json,
            strict: false,
            timeout: expired,
        },
    )
    .expect("symbol lookup");
    assert_eq!(
        symbols.truncation.reason,
        Some(TruncationReason::QueryTimeout)
    );
    assert!(symbols.truncation.omitted_is_lower_bound);
    assert!(symbols.results.is_empty());

    let mut lexical = common::request("target", SearchMode::Literal);
    lexical.timeout = expired;
    let hits = search(workspace.path(), &lexical).expect("lexical search");
    assert_eq!(hits.truncation.reason, Some(TruncationReason::QueryTimeout));
    assert!(hits.truncation.omitted_is_lower_bound);
    assert!(hits.hits.is_empty());
}

#[test]
fn caps_are_reported_when_a_traversal_reaches_them() {
    let source = callers_source(10);
    let workspace = indexed(&[("a.rs", source.as_bytes())]);
    let limited = |limits: CallLimits, query: &str, operation: CallQuery| {
        let mut capped = request(query, operation);
        capped.limits = limits;
        run(workspace.path(), &capped)
    };

    let scan = limited(
        CallLimits {
            scan_cap: 4,
            ..CallLimits::default()
        },
        "target",
        CallQuery::Callers { depth: 1 },
    );
    assert!(scan.truncation_reasons.contains("scan_cap"));
    let groups = groups(&scan);
    assert!(groups.iter().map(|group| group.links.len()).sum::<usize>() <= 4);

    let nodes = limited(
        CallLimits {
            node_cap: 3,
            ..CallLimits::default()
        },
        "target",
        CallQuery::Callers { depth: 1 },
    );
    assert!(nodes.truncation_reasons.contains("node_cap"));
    assert!(nodes.omitted_results > 0);

    let candidates = limited(
        CallLimits {
            candidate_cap: 2,
            ..CallLimits::default()
        },
        "target",
        CallQuery::Refs { qualifier: None },
    );
    assert!(candidates.truncation_reasons.contains("candidate_cap"));
    let sites = sites(&candidates);
    assert_eq!(sites.len(), 2);
}

#[test]
fn target_cap_limits_listed_targets_but_not_the_total() {
    let mut source = String::from("fn entry() { ping(); }\n");
    for index in 0..5 {
        writeln!(
            source,
            "struct S{index}; impl S{index} {{ fn ping() {{}} }}"
        )
        .expect("append definition");
    }
    let workspace = indexed(&[("a.rs", source.as_bytes())]);
    let mut capped = request("entry", CallQuery::Callees);
    capped.limits = CallLimits {
        target_cap: 2,
        ..CallLimits::default()
    };

    let report = run(workspace.path(), &capped);

    let calls = callees(&report);
    assert_eq!(calls[0].targets.len(), 2);
    assert_eq!(calls[0].total.count, 5);
    assert!(report.truncation_reasons.contains("target_cap"));
}

#[test]
fn partial_extraction_in_scope_keeps_results_from_looking_fresh() {
    let workspace = indexed(&[("a.rs", b"fn target() {}\nfn broken( {\n")]);

    let calls = run(
        workspace.path(),
        &request("target", CallQuery::Refs { qualifier: None }),
    );
    assert_eq!(calls.partial_extractions, 1);
    assert_eq!(calls.freshness, rhumbly_core::Freshness::Partial);

    let symbols = find_symbols(
        workspace.path(),
        &SymbolRequest {
            query: "target".to_owned(),
            kinds: Vec::new(),
            language: None,
            ignore_case: false,
            limit: 10,
            budget_bytes: DEFAULT_BUDGET_BYTES,
            format: BudgetFormat::Json,
            strict: false,
            timeout: DEFAULT_TIMEOUT,
        },
    )
    .expect("symbol lookup");
    assert_eq!(symbols.partial_extractions, 1);
    assert_eq!(symbols.freshness, rhumbly_core::Freshness::Partial);
}

#[test]
fn candidates_that_failed_grounding_are_excluded_not_unresolved() {
    let workspace = indexed(&[
        ("a.rs", b"fn entry() { helper(); }\n"),
        ("b.rs", b"fn helper() {}\n"),
    ]);
    fs::write(workspace.path().join("b.rs"), b"fn changed() {}\n").expect("edit target file");

    let report = run(workspace.path(), &request("entry", CallQuery::Callees));

    let calls = callees(&report);
    assert_eq!(calls.len(), 1);
    assert!(calls[0].targets.is_empty());
    assert!(!calls[0].unresolved);
    assert_eq!(calls[0].total.count, 1);
    assert_eq!(calls[0].targets_excluded_stale, 1);
    assert_eq!(report.freshness, rhumbly_core::Freshness::Stale);
}

#[test]
fn constructor_style_calls_count_the_constructed_type_in_their_ambiguity() {
    let workspace = indexed(&[(
        "Use.cs",
        b"class Widget { }\nclass User { void Go() { new Widget(); } }\n",
    )]);

    let report = run(
        workspace.path(),
        &request("Widget", CallQuery::Callers { depth: 1 }),
    );

    let groups = groups(&report);
    assert_eq!(groups[0].links[0].ambiguity.count, 1);
}

#[test]
fn data_members_sharing_a_name_are_never_call_graph_roots() {
    let workspace = indexed(&[(
        "a.rs",
        b"struct Holder { target: u32 }\nfn target() {}\nfn caller() { target(); }\n",
    )]);

    for operation in [CallQuery::Callers { depth: 1 }, CallQuery::Callees] {
        let report = run(workspace.path(), &request("target", operation));
        assert_eq!(report.roots.len(), 1);
        assert_eq!(report.roots[0].kind, SymbolKind::Function);
    }
}

#[test]
fn php_names_match_without_regard_to_ascii_case() {
    let workspace = indexed(&[(
        "a.php",
        b"<?php\nfunction Ping() {}\nfunction go() { ping(); }\n",
    )]);

    let callers = run(
        workspace.path(),
        &request("Ping", CallQuery::Callers { depth: 1 }),
    );
    let groups = groups(&callers);
    assert_eq!(groups[0].links[0].site.name, "ping");
    assert_eq!(groups[0].links[0].ambiguity.count, 1);

    let report = run(workspace.path(), &request("go", CallQuery::Callees));
    let calls = callees(&report);
    assert_eq!(calls[0].targets.len(), 1);
    assert!(!calls[0].unresolved);
}
