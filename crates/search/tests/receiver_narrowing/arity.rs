use super::{Link, assert_links, callees, callers, indexed, query};
use rhumbly_search::{
    BudgetFormat, DEFAULT_TIMEOUT,
    calls::{CallLimits, CallQuery, CallRequest, CandidateTarget, find_calls},
};
use std::path::Path;

pub(super) fn assert_overloads(
    root: &Path,
    enclosing: &str,
    called_name: &str,
    name_count: usize,
    expected: &[u64],
) {
    let outgoing = query(root, enclosing, CallQuery::Callees, false);
    let calls: Vec<_> = callees(&outgoing)
        .iter()
        .filter(|call| call.site.name == called_name)
        .collect();
    assert_eq!(calls.len(), 1, "{enclosing} → {called_name}");
    let call = calls[0];
    assert_eq!(call.site.name, called_name);
    assert_eq!(call.total.count, name_count);
    assert_eq!(call.targets_excluded_narrowing, name_count - expected.len());
    assert!(!call.unresolved);

    let incoming = find_calls(
        root,
        &CallRequest {
            query: called_name.to_owned(),
            operation: CallQuery::Callers { depth: 1 },
            language: None,
            ignore_case: false,
            limit: 50,
            budget_bytes: 65_536,
            format: BudgetFormat::Json,
            all_candidates: true,
            snippet: false,
            strict: false,
            timeout: DEFAULT_TIMEOUT,
            limits: CallLimits::default(),
        },
    )
    .expect("query incoming calls")
    .results;
    let incoming_targets = callers(&incoming)
        .iter()
        .flat_map(|group| &group.links)
        .filter(|link| {
            link.site.path == call.site.path && link.site.name_range == call.site.name_range
        })
        .flat_map(|link| std::iter::once(&link.target).chain(&link.other_targets));
    for (direction, targets) in [
        ("callees", call.targets.iter().collect::<Vec<_>>()),
        ("callers", incoming_targets.collect()),
    ] {
        let mut lines: Vec<_> = targets
            .into_iter()
            .map(|target: &CandidateTarget| target.definition.line)
            .collect();
        lines.sort_unstable();
        assert_eq!(lines, expected, "{direction} for {enclosing}");
    }
}

#[test]
fn csharp_filters_sibling_overloads_by_required_and_optional_counts() {
    let workspace = indexed(&[(
        "sample.cs",
        b"class Owner {
    void Ping() {}
    void Ping(int first, int second = 0) {}
    void Empty() { Ping(); }
    void Required() { Ping(1); }
    void Named() { Ping(second: 2, first: 1); }
    void Excess() { Ping(1, 2, 3); }
    void Arglist() { Ping(__arglist(1, 2, 3)); }
}",
    )]);

    for (method, expected) in [
        ("Empty", &[2][..]),
        ("Required", &[3][..]),
        ("Named", &[2, 3][..]),
        ("Excess", &[][..]),
        ("Arglist", &[2, 3][..]),
    ] {
        assert_overloads(
            workspace.path(),
            &format!("Owner.{method}"),
            "Ping",
            2,
            expected,
        );
    }
}

#[test]
fn csharp_keeps_all_receiver_selected_candidates_for_named_arguments() {
    let workspace = indexed(&[(
        "sample.cs",
        b"class Owner {
    void Ping(int first, int second, params int[] rest) {}
    void Ping(int first) {}
    void Ping() {}
    void Positional() { Ping(1); }
    void Named() { Ping(first: 1); }
    void Expanded() { Ping(1, 2, 3, 4); }
}
class Other { void Ping(int first) {} }",
    )]);

    for (method, expected) in [
        ("Positional", &[3][..]),
        ("Named", &[2, 3, 4][..]),
        ("Expanded", &[2][..]),
    ] {
        assert_overloads(
            workspace.path(),
            &format!("Owner.{method}"),
            "Ping",
            4,
            expected,
        );
    }
}

#[test]
fn csharp_object_creation_filters_constructor_overloads_by_arity() {
    let workspace = indexed(&[(
        "sample.cs",
        b"class Widget {
    public Widget() {}
    public Widget(int value) {}
}
class Entry {
    void Empty() { var widget = new Widget(); }
    void WithValue() { var widget = new Widget(1); }
}",
    )]);

    assert_overloads(workspace.path(), "Entry.Empty", "Widget", 3, &[1, 2]);
    assert_overloads(workspace.path(), "Entry.WithValue", "Widget", 3, &[1, 3]);
}

#[test]
fn csharp_extension_arity_accepts_instance_and_static_forms() {
    let workspace = indexed(&[(
        "sample.cs",
        b"class Service {}
static class Extensions {
    public static void Ping(this Service receiver, int value) {}
    public static void Ping(this Service receiver, int value, int other) {}
    public static void Unqualified(Service receiver) { Ping(receiver, 1); }
}
class Entry {
    void Instance(Service receiver) { receiver.Ping(1); }
    void Static(Service receiver) { Extensions.Ping(receiver, 1); }
}",
    )]);

    assert_overloads(workspace.path(), "Entry.Instance", "Ping", 2, &[3]);
    assert_overloads(workspace.path(), "Entry.Static", "Ping", 2, &[3, 4]);
    assert_overloads(
        workspace.path(),
        "Extensions.Unqualified",
        "Ping",
        2,
        &[3, 4],
    );
}

#[test]
fn csharp_arity_cannot_restore_a_base_member_hidden_by_the_nearest_definer() {
    let workspace = indexed(&[(
        "sample.cs",
        b"class Base { public void Ping() {} }
class Child : Base { public void Ping(int value) {} }
class Entry { void Run(Child child) { child.Ping(); } }",
    )]);

    assert_links(workspace.path(), "Entry.Run", "Ping", 2, &[]);
}

#[test]
fn rust_keeps_name_candidates_with_different_parameter_counts() {
    let workspace = indexed(&[(
        "sample.rs",
        b"struct A;
impl A { fn ping() {} }
struct B;
impl B { fn ping(value: u32) {} }
fn run() { ping(); }",
    )]);

    assert_links(
        workspace.path(),
        "run",
        "ping",
        2,
        &[Link::candidate("A.ping"), Link::candidate("B.ping")],
    );
}

#[test]
fn csharp_keeps_unknown_candidates_when_every_known_overload_fails() {
    let workspace = indexed(&[(
        "sample.cs",
        b"class Widget { public Widget(int value) {} }
class Entry { void Run() { var widget = new Widget(); } }",
    )]);
    let outgoing = query(workspace.path(), "Entry.Run", CallQuery::Callees, false);
    let call = &callees(&outgoing)[0];
    assert_eq!(call.total.count, 2);
    assert_eq!(call.targets_excluded_narrowing, 1);
    assert_eq!(call.targets.len(), 1);
    assert_eq!(
        call.targets[0].definition.kind,
        rhumbly_core::SymbolKind::Class
    );
    assert_overloads(workspace.path(), "Entry.Run", "Widget", 2, &[1]);
}

#[test]
fn csharp_keeps_arity_inapplicable_dynamic_calls() {
    let workspace = indexed(&[(
        "sample.cs",
        b"class Target { void Ping(int value) {} }
class Entry { void Run(dynamic receiver) { receiver.Ping(); } }",
    )]);
    assert_links(
        workspace.path(),
        "Entry.Run",
        "Ping",
        1,
        &[Link::candidate("Target.Ping")],
    );
}
