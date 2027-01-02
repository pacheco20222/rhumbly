use super::support::{indexed, json, links, notices, output};

#[test]
fn only_calls_that_could_be_the_queried_one_are_counted() {
    let repo = indexed(&[
        (
            "lib.rs",
            "struct Widget;\nimpl Widget { fn new() -> Self { Widget } }\nfn make() { Widget::new(); Gear::new(); Vec::new(); String::new(); }\n",
        ),
        (
            "Log.cs",
            "class Log {\n  public void Write(int a) {}\n}\nclass App {\n  void Run(Log log, Other o) { log.Write(1); log.Write(1, 2); o.Write(1, 2); }\n}\n",
        ),
    ]);
    // `Gear::new` and `Vec::new` name other types.
    let report = json(repo.path(), &["callers", "Widget.new"]);
    assert_eq!(links(&report).len(), 1, "{report}");
    assert!(!notices(&report).contains("not linked"), "{report}");
    // The two-argument call on a `Log` fits no overload, and `o` is an `Other`.
    let report = json(repo.path(), &["callers", "Log.Write"]);
    let text = notices(&report);
    assert!(
        text.contains("1 call of this name was not linked"),
        "{text}"
    );
    assert!(text.contains("rhumbly refs Write"), "{text}");
    assert_eq!(report["calls_not_linked"]["count"], 1, "{report}");
    assert!(!output(repo.path(), &["callers", "Log.Write"]).is_empty());
}

#[test]
fn a_type_is_not_called() {
    let repo = indexed(&[
        (
            "lib.rs",
            "struct Widget;\nimpl Widget { fn run(&self) {} }\n",
        ),
        ("shape.ts", "export interface Shape { area(): number }\n"),
        ("Job.cs", "class Job { void Run() {} }\n"),
    ]);
    for name in ["Widget", "Shape", "Job"] {
        let report = json(repo.path(), &["callers", name]);
        let text = notices(&report);
        assert!(text.contains("a type is not called"), "{name}: {report}");
        assert!(text.contains(&format!("rhumbly refs {name}")), "{text}");
        assert!(text.contains(&format!("rhumbly callers {name}.")), "{text}");
    }
}

#[test]
fn an_overloaded_method_lists_each_call_site_once() {
    let repo = indexed(&[(
        "Log.cs",
        "class Log {\n  public void Write(int a) {}\n  public void Write(string a) {}\n}\nclass App {\n  void Run(Log log, object x) { log.Write(x); }\n}\n",
    )]);
    let report = json(repo.path(), &["callers", "Log.Write"]);
    let sites: Vec<_> = report["results"]
        .as_array()
        .expect("results")
        .iter()
        .flat_map(|group| group["links"].as_array().expect("links"))
        .collect();
    assert_eq!(sites.len(), 1, "{report}");
    let others = sites[0]["other_targets"].as_array().expect("other targets");
    assert_eq!(others.len(), 1, "{report}");
    assert_eq!(report["truncation"]["omitted_results"], 0);
    let compact = output(repo.path(), &["callers", "Log.Write"]);
    assert!(compact.contains("-- 1 results"), "{compact}");
    assert!(
        compact.contains("1 of 2 overloads") || compact.contains("2 overloads"),
        "{compact}"
    );
}

#[test]
fn go_implicit_implementations_are_never_an_unqualified_zero() {
    let repo = indexed(&[(
        "shape.go",
        "package shape\n\ntype Shape interface{ Area() int }\n\ntype Box struct{}\n\nfunc (Box) Area() int { return 1 }\n",
    )]);
    for name in ["Shape", "Shape.Area"] {
        let report = json(repo.path(), &["implementations", name]);
        if report["targets"].as_array().expect("targets").is_empty() {
            continue;
        }
        assert_eq!(report["resolution"], "incomplete", "{report}");
        assert!(
            notices(&report).contains("Go implicit interface implementations are not resolved"),
            "{report}"
        );
    }
}
