#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use std::{fs, path::Path};

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::Value;
use tempfile::{TempDir, tempdir};

#[path = "calls/bounds.rs"]
mod bounds;
#[path = "calls/callees.rs"]
mod callees;
#[path = "calls/grouped.rs"]
mod grouped;
#[path = "calls/grouped_callees.rs"]
mod grouped_callees;
#[path = "calls/grouped_candidates.rs"]
mod grouped_candidates;
#[path = "calls/grouped_size.rs"]
mod grouped_size;
#[path = "calls/output.rs"]
mod output;
#[path = "calls/receivers.rs"]
mod receivers;

const SOURCE: &str = "fn alpha() { beta(); }\n\
                      fn beta() { alpha(); }\n\
                      fn entry() { alpha(); Alpha(); missing(); }\n\
                      struct Foo;\n\
                      impl Foo { fn make() {} }\n\
                      struct Bar;\n\
                      impl Bar { fn make() {} }\n\
                      fn factory() { Foo::make(); }\n";

fn rhumbly(repo: &Path, args: &[&str]) -> Command {
    let mut process = Command::new(env!("CARGO_BIN_EXE_rhumbly"));
    process.args(args).arg("--repo").arg(repo);
    process
}

fn indexed_repo() -> TempDir {
    let repo = tempdir().expect("create workspace");
    fs::write(repo.path().join("calls.rs"), SOURCE).expect("write fixture");
    rhumbly(repo.path(), &["index"]).assert().success();
    repo
}

fn report(repo: &Path, args: &[&str]) -> Value {
    let result = rhumbly(repo, args).assert().success();
    serde_json::from_slice(&result.get_output().stdout).expect("parse call report")
}

fn hits(report: &Value) -> &[Value] {
    report["results"].as_array().expect("call results")
}

fn source_range(hit: &Value, key: &str) -> &'static str {
    let range = &hit[key];
    let start = usize::try_from(range["start"].as_u64().expect("start byte")).expect("offset");
    let end = usize::try_from(range["end"].as_u64().expect("end byte")).expect("offset");
    &SOURCE[start..end]
}

#[test]
fn refs_reports_explicit_calls_in_exact_case_before_ascii_folded_matches() {
    let repo = indexed_repo();
    let exact = report(repo.path(), &["refs", "alpha", "--format", "json"]);
    assert_eq!(exact["schema"], "rhumbly.refs.v1");
    assert_eq!(exact["snapshot"]["freshness"], "fresh");
    assert_eq!(hits(&exact).len(), 2);
    for (hit, line) in hits(&exact).iter().zip([2, 3]) {
        assert_eq!(hit["path"], "calls.rs");
        assert_eq!(hit["line"], line);
        assert_eq!(source_range(hit, "byte_range"), "alpha()");
        assert_eq!(source_range(hit, "name_range"), "alpha");
        assert_eq!(hit["provenance"]["certainty"], "explicit");
    }

    let folded = report(
        repo.path(),
        &["refs", "alpha", "--ignore-case", "--format", "json"],
    );
    let names: Vec<_> = hits(&folded)
        .iter()
        .map(|hit| source_range(hit, "name_range"))
        .collect();
    assert_eq!(names, ["alpha", "alpha", "Alpha"]);
}

#[test]
fn refs_qualifier_filters_call_sites() {
    let repo = indexed_repo();

    for (qualifier, expected) in [("Foo", 1), ("Bar", 0)] {
        let result = report(
            repo.path(),
            &["refs", "make", "--qualifier", qualifier, "--format", "json"],
        );
        assert_eq!(hits(&result).len(), expected);
        if let Some(hit) = hits(&result).first() {
            assert_eq!(hit["qualifier"], "Foo");
            assert_eq!(source_range(hit, "byte_range"), "Foo::make()");
        }
    }
}

#[test]
fn refs_excludes_stale_hits_and_strict_refuses_the_query() {
    let repo = indexed_repo();
    fs::write(repo.path().join("calls.rs"), "fn changed() {}").expect("edit indexed source");

    let result = report(repo.path(), &["refs", "alpha", "--format", "json"]);
    assert_eq!(result["snapshot"]["freshness"], "stale");
    assert!(hits(&result).is_empty());
    rhumbly(repo.path(), &["refs", "alpha", "--strict"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("run `rhumbly index`"));
}

#[test]
fn call_queries_report_missing_extraction_coverage_and_refuse_it_in_strict_mode() {
    let repo = indexed_repo();
    fs::write(repo.path().join("large.rs"), " ".repeat(1_048_577))
        .expect("write oversized fixture");
    rhumbly(repo.path(), &["index"]).assert().success();

    for command in ["refs", "callers", "callees"] {
        let result = rhumbly(repo.path(), &[command, "alpha", "--format", "json"])
            .assert()
            .success()
            .stderr(predicate::str::contains(
                "missing extractions for 1 of 2 rust files",
            ));
        let report: Value =
            serde_json::from_slice(&result.get_output().stdout).expect("parse call report");
        assert_eq!(report["coverage"]["languages"]["rust"]["files"], 2);
        assert_eq!(report["coverage"]["languages"]["rust"]["extracted"], 1);
        assert_eq!(report["snapshot"]["freshness"], "partial");
        rhumbly(repo.path(), &[command, "alpha", "--strict"])
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains("run `rhumbly index`"));
    }
}

#[test]
fn callers_respects_depth_without_reexpanding_a_cycle() {
    let repo = indexed_repo();

    for (depth, expected) in [("1", 2), ("2", 3), ("3", 3)] {
        let result = report(
            repo.path(),
            &[
                "callers",
                "alpha",
                "--depth",
                depth,
                "--format",
                "json",
                "--all-candidates",
            ],
        );
        assert_eq!(result["targets"].as_array().expect("root targets").len(), 1);
        assert_eq!(result["targets"][0]["qualified_name"], "alpha");
        assert_eq!(result["truncation"]["frontier_unexpanded"], depth == "1");
        assert!(
            !result["truncation"]["reasons"]
                .as_array()
                .expect("truncation reasons")
                .contains(&Value::from("depth"))
        );
        if depth == "1" {
            assert_eq!(result["truncation"]["truncated"], false);
        }
        let mut edges: Vec<_> = hits(&result)
            .iter()
            .flat_map(|group| {
                let caller = group["caller"]["qualified_name"].as_str().expect("caller");
                group["links"]
                    .as_array()
                    .expect("caller links")
                    .iter()
                    .map(move |link| {
                        let target = link["target"]["qualified_name"].as_str().expect("target");
                        let depth = link["depth"].as_u64().expect("depth");
                        (caller, target, depth)
                    })
            })
            .collect();
        edges.sort_unstable();
        let all = [
            ("alpha", "beta", 2),
            ("beta", "alpha", 1),
            ("entry", "alpha", 1),
        ];
        assert_eq!(edges, &all[all.len() - expected..]);
    }
}

#[test]
fn callers_applies_path_qualifier_and_preserves_name_ambiguity() {
    let repo = indexed_repo();

    let matching = report(
        repo.path(),
        &[
            "callers",
            "Foo::make",
            "--format",
            "json",
            "--all-candidates",
        ],
    );
    assert_eq!(hits(&matching).len(), 1);
    let group = &hits(&matching)[0];
    assert_eq!(group["caller"]["qualified_name"], "factory");
    let links = group["links"].as_array().expect("caller links");
    assert_eq!(links.len(), 1);
    assert_candidate(&links[0]);
    assert_eq!(
        links[0]["ambiguity"],
        serde_json::json!({"count": 2, "at_least": false})
    );
    assert_eq!(links[0]["site"]["qualifier"], "Foo");

    let rejected = report(
        repo.path(),
        &[
            "callers",
            "Bar::make",
            "--format",
            "json",
            "--all-candidates",
        ],
    );
    assert_eq!(
        rejected["targets"].as_array().expect("root targets").len(),
        1
    );
    assert!(hits(&rejected).is_empty());
}

fn assert_candidate(link: &Value) {
    assert_eq!(link["certainty"], "candidate");
    assert_eq!(link["resolution"], "name_match");
    assert_eq!(link["resolver"], "rhumbly.namematch/1");
}

#[test]
fn refs_never_attaches_an_extraction_to_a_different_file_language() {
    let repo = tempdir().expect("create workspace");
    for filename in ["shared.rs", "shared.cs", "shared.txt"] {
        fs::write(
            repo.path().join(filename),
            "fn alpha() { beta(); }\nfn beta() {}\n",
        )
        .expect("write identical source");
    }
    rhumbly(repo.path(), &["index"]).assert().success();

    let result = report(
        repo.path(),
        &["refs", "beta", "--lang", "rust", "--format", "json"],
    );
    let files: Vec<_> = hits(&result)
        .iter()
        .map(|hit| (hit["path"].as_str(), hit["language"].as_str()))
        .collect();
    assert_eq!(files, [(Some("shared.rs"), Some("rust"))]);
}
