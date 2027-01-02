use super::{
    AWKWARD, definition, render, render_candidates, report, request, site, target, target_resolved,
};
use crate::output::{OutputFormat, escaped};
use rhumbly_core::{Certainty, ReceiverKind, RelativePath};
use rhumbly_search::calls::{CallQuery, CallResults, CallerGroup, CallerLink, DefinitionCount};
use std::borrow::Cow;

#[test]
fn control_characters_in_path_name_and_resolver_are_escaped_on_one_line() {
    let mut def = definition();
    def.path = RelativePath::new("src/stock.rs").expect("path");
    def.qualified_name = format!("Stock{AWKWARD}.post");
    let mut call_site = site(ReceiverKind::Expression);
    call_site.path = RelativePath::new("src/caller\u{1}file.rs").expect("path");
    call_site.line = 12;
    call_site.column = 4;
    let mut caller_def = definition();
    caller_def.path = call_site.path.clone();
    caller_def.qualified_name = format!("Caller{AWKWARD}\nName");
    let mut link_target = target();
    link_target.definition = def.clone();
    link_target.resolver = Cow::Owned(format!("rhumbly.custom{AWKWARD}\n/1"));

    link_target.certainty = Certainty::VerifiedStatic;
    let link = CallerLink {
        site: call_site,
        target: link_target,
        ambiguity: DefinitionCount {
            count: 1,
            at_least: false,
        },
        other_targets: Vec::new(),
        depth: 1,
    };
    let rep = report(
        vec![def.clone()],
        CallResults::Callers(vec![CallerGroup {
            caller: Some(caller_def),
            links: vec![link],
        }]),
    );
    let compact = render(
        OutputFormat::Compact,
        &request(CallQuery::Callers { depth: 1 }),
        &rep,
    );
    assert!(!compact.contains('\u{1}'), "{compact}");
    assert!(!compact.contains('\u{e0001}'), "{compact}");
    assert!(!compact.contains('\u{7f}'), "{compact}");
    assert!(
        compact.contains(&escaped("src/caller\u{1}file.rs")),
        "{compact}"
    );
    assert!(
        compact.contains(&format!(
            "  {}: 12\n",
            escaped(&format!("Caller{AWKWARD}\nName"))
        )),
        "{compact}"
    );
    assert!(
        compact.contains(&escaped(&format!("rhumbly.custom{AWKWARD}\n/1"))),
        "{compact}"
    );
}

#[test]
fn refs_with_verified_static_and_explicit_marks_the_minority_either_way() {
    let make_site = |path: &str, caller: &str, line: u64, certainty: Certainty| {
        let mut s = site(ReceiverKind::Expression);
        s.path = RelativePath::new(path).expect("path");
        s.line = line;
        s.range = rhumbly_core::ByteRange::new(line * 10, line * 10 + 5).expect("range");
        s.name_range = s.range;
        s.enclosing = Some(rhumbly_search::calls::Enclosing {
            kind: rhumbly_core::SymbolKind::Function,
            qualified_name: caller.to_owned(),
        });
        s.provenance.certainty = certainty;
        s
    };

    // 1 verified_static + 2 explicit -> heading explicit, verified_static marked
    let rep_explicit_majority = report(
        Vec::new(),
        CallResults::Refs(vec![
            make_site("src/a.rs", "A.one", 10, Certainty::Explicit),
            make_site("src/a.rs", "A.one", 20, Certainty::Explicit),
            make_site("src/b.rs", "B.two", 30, Certainty::VerifiedStatic),
        ]),
    );
    let out = render(
        OutputFormat::Compact,
        &request(CallQuery::Refs { qualifier: None }),
        &rep_explicit_majority,
    );
    assert!(out.contains("3 calls in 2 files  explicit\n"), "{out}");
    assert!(out.contains("  A.one: 10, 20\n"), "{out}");
    assert!(out.contains("  B.two: 30  [verified_static]\n"), "{out}");

    // 2 verified_static + 1 explicit -> heading verified_static, explicit marked
    let rep_verified_majority = report(
        Vec::new(),
        CallResults::Refs(vec![
            make_site("src/a.rs", "A.one", 10, Certainty::VerifiedStatic),
            make_site("src/a.rs", "A.one", 20, Certainty::VerifiedStatic),
            make_site("src/b.rs", "B.two", 30, Certainty::Explicit),
        ]),
    );
    let out = render(
        OutputFormat::Compact,
        &request(CallQuery::Refs { qualifier: None }),
        &rep_verified_majority,
    );
    assert!(
        out.contains("3 calls in 2 files  verified_static\n"),
        "{out}"
    );
    assert!(out.contains("  A.one: 10, 20\n"), "{out}");
    assert!(out.contains("  B.two: 30  [explicit]\n"), "{out}");
}

#[test]
fn links_and_name_match_at_same_site_never_puts_site_in_both() {
    let mut def = definition();
    def.path = RelativePath::new("src/stock.rs").expect("path");
    def.qualified_name = "Stock.post".to_owned();
    def.line = 10;

    let mut caller = definition();
    caller.path = RelativePath::new("src/use.rs").expect("path");
    caller.qualified_name = "Use.go".to_owned();

    let make_shared_site = || {
        let mut s = site(ReceiverKind::Expression);
        s.path = RelativePath::new("src/use.rs").expect("path");
        s.line = 42;
        s
    };

    let mut inferred = target_resolved("receiver_type");
    inferred.definition = def.clone();
    let mut name_match = target_resolved("name_match");
    name_match.definition = def.clone();

    let rep = report(
        vec![def.clone()],
        CallResults::Callers(vec![CallerGroup {
            caller: Some(caller),
            links: vec![
                CallerLink {
                    site: make_shared_site(),
                    target: inferred,
                    ambiguity: DefinitionCount {
                        count: 2,
                        at_least: false,
                    },
                    other_targets: Vec::new(),
                    depth: 1,
                },
                CallerLink {
                    site: make_shared_site(),
                    target: name_match,
                    ambiguity: DefinitionCount {
                        count: 2,
                        at_least: false,
                    },
                    other_targets: Vec::new(),
                    depth: 1,
                },
            ],
        }]),
    );
    let out = render_candidates(
        OutputFormat::Compact,
        &request(CallQuery::Callers { depth: 1 }),
        &rep,
        false,
    );
    assert!(out.contains("  Use.go: 42\n"), "{out}");
    assert!(!out.contains("name only, not links:"), "{out}");
}

#[test]
fn name_only_rows_print_candidates_once_one_is_not_a_queried_definition() {
    let make_def = |name: &str, path: &str, line: u64| {
        let mut d = definition();
        d.qualified_name = name.to_owned();
        d.path = RelativePath::new(path).expect("path");
        d.line = line;
        d.byte_range = rhumbly_core::ByteRange::new(line, line + 5).expect("range");
        d
    };
    let defs = [
        make_def("A.post", "src/a.rs", 10),
        make_def("B.post", "src/b.rs", 20),
        make_def("C.post", "src/c.rs", 30),
        make_def("D.post", "src/d.rs", 40),
        make_def("E.post", "src/e.rs", 50),
    ];
    let mut caller = definition();
    caller.path = RelativePath::new("src/use.rs").expect("path");
    caller.qualified_name = "Use.go".to_owned();
    let make_call_site = |line: u64, start: u64| {
        let mut s = site(ReceiverKind::Expression);
        s.path = RelativePath::new("src/use.rs").expect("path");
        s.name = "post".to_owned();
        s.line = line;
        s.range = rhumbly_core::ByteRange::new(start, start + 6).expect("range");
        s.name_range = s.range;
        s
    };

    // Every candidate is a queried definition: the heading says it all.
    let links_d1: Vec<CallerLink> = defs
        .iter()
        .map(|d| {
            let mut t = target_resolved("name_match");
            t.definition = d.clone();
            CallerLink {
                site: make_call_site(7, 100),
                target: t,
                ambiguity: DefinitionCount {
                    count: 5,
                    at_least: false,
                },
                other_targets: Vec::new(),
                depth: 1,
            }
        })
        .collect();
    let rep_d1 = report(
        defs.to_vec(),
        CallResults::Callers(vec![CallerGroup {
            caller: Some(caller.clone()),
            links: links_d1,
        }]),
    );
    let out_d1 = render_candidates(
        OutputFormat::Compact,
        &request(CallQuery::Callers { depth: 1 }),
        &rep_d1,
        false,
    );
    assert!(out_d1.contains("  Use.go: 7\n"), "{out_d1}");
    assert!(
        !out_d1.contains(" -> ") && !out_d1.contains("candidates:"),
        "{out_d1}"
    );

    // Depth 2: union of candidates across two calls in the same row, capped at CANDIDATE_SAMPLE.
    let links_d2: Vec<CallerLink> = defs
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let mut t = target_resolved("name_match");
            t.definition = d.clone();
            let (line, start) = if i < 2 { (7, 100) } else { (9, 120) };
            CallerLink {
                site: make_call_site(line, start),
                target: t,
                ambiguity: DefinitionCount {
                    count: 5,
                    at_least: false,
                },
                other_targets: Vec::new(),
                depth: 2,
            }
        })
        .collect();
    let rep_d2 = report(
        vec![defs[0].clone()],
        CallResults::Callers(vec![CallerGroup {
            caller: Some(caller),
            links: links_d2,
        }]),
    );
    let out_d2 = render_candidates(
        OutputFormat::Compact,
        &request(CallQuery::Callers { depth: 2 }),
        &rep_d2,
        false,
    );
    assert!(
        out_d2.contains(
            "  Use.go: 7, 9 candidates: A.post src/a.rs:10, B.post src/b.rs:20, C.post src/c.rs:30 (+2 more) depth 2\n"
        ),
        "{out_d2}"
    );
    assert!(!out_d2.contains(" -> "), "{out_d2}");
}

#[test]
fn mixed_evidence_tie_takes_first_in_order() {
    let mut def = definition();
    def.path = RelativePath::new("src/stock.rs").expect("path");
    def.qualified_name = "Stock.post".to_owned();
    def.line = 10;

    let make_link =
        |path: &str, caller_name: &str, line: u64, res: &'static str, resolver: &'static str| {
            let mut caller = definition();
            caller.path = RelativePath::new(path).expect("path");
            caller.qualified_name = caller_name.to_owned();
            let mut s = site(ReceiverKind::Expression);
            s.path = RelativePath::new(path).expect("path");
            s.line = line;
            let mut t = target_resolved(res);
            t.definition = def.clone();
            t.resolver = Cow::Borrowed(resolver);
            CallerGroup {
                caller: Some(caller),
                links: vec![CallerLink {
                    site: s,
                    target: t,
                    ambiguity: DefinitionCount {
                        count: 1,
                        at_least: false,
                    },
                    other_targets: Vec::new(),
                    depth: 1,
                }],
            }
        };

    let rep = report(
        vec![def.clone()],
        CallResults::Callers(vec![
            make_link("src/a.rs", "A.go", 10, "own_type", "rhumbly.owntype/2"),
            make_link(
                "src/b.rs",
                "B.go",
                20,
                "receiver_type",
                "rhumbly.receivertype/2",
            ),
        ]),
    );
    let out = render(
        OutputFormat::Compact,
        &request(CallQuery::Callers { depth: 1 }),
        &rep,
    );
    assert!(
        out.contains("2 calls in 2 files  inferred own_type\n"),
        "{out}"
    );
    assert!(out.contains("  A.go: 10\n"), "{out}");
    assert!(
        out.contains("  B.go: 20  [inferred receiver_type]\n"),
        "{out}"
    );
}
