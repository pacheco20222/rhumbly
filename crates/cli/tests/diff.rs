#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use std::{fs, path::Path};

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::Value;
use tempfile::{TempDir, tempdir_in};

fn secure_dir() -> TempDir {
    let parent = std::env::var_os("RHUMBLY_TEST_SECURE_TOOL_DIR")
        .or_else(|| std::env::var_os("HOME"))
        .or_else(|| std::env::var_os("USERPROFILE"))
        .expect("set RHUMBLY_TEST_SECURE_TOOL_DIR, HOME or USERPROFILE to a trusted directory");
    tempdir_in(parent).expect("create trusted diff fixture")
}

fn rhumbly(repo: &Path, args: &[&str]) -> Command {
    let mut process = Command::new(env!("CARGO_BIN_EXE_rhumbly"));
    process.args(args).arg("--repo").arg(repo);
    process
}

fn report(repo: &Path, args: &[&str]) -> Value {
    let result = rhumbly(repo, args)
        .assert()
        .success()
        .stderr(predicate::str::is_empty());
    serde_json::from_slice(&result.get_output().stdout).expect("parse report")
}

#[test]
fn diff_compares_retained_generations_and_reports_collected_ids_as_unavailable() {
    let directory = secure_dir();
    let repo = directory.path();
    fs::write(
        repo.join("main.rs"),
        "fn changed() { target(); }\nfn removed() {}\nfn target() {}\n",
    )
    .expect("write initial source");
    rhumbly(repo, &["index"]).assert().success();

    fs::write(
        repo.join("main.rs"),
        "fn changed(value: i32) { target(); }\nfn added() {}\nfn target() {}\n",
    )
    .expect("write changed source");
    rhumbly(repo, &["index"]).assert().success();

    let diff = report(repo, &["diff", "--format", "json"]);
    assert_eq!(diff["schema"], "rhumbly.diff.v1");
    assert_eq!(diff["status"], "available");
    assert!(
        diff["symbols"]["added"]
            .as_array()
            .expect("added symbols")
            .iter()
            .any(|symbol| symbol["name"] == "added")
    );
    assert!(
        diff["symbols"]["removed"]
            .as_array()
            .expect("removed symbols")
            .iter()
            .any(|symbol| symbol["name"] == "removed")
    );
    assert!(
        diff["symbols"]["changed"]
            .as_array()
            .expect("changed symbols")
            .iter()
            .any(|symbol| {
                symbol["before"]["name"] == "changed"
                    && symbol["after"]["name"] == "changed"
                    && symbol["range_changed"] == true
            }),
        "{diff}"
    );
    assert!(
        diff["edges"]["added"]
            .as_array()
            .expect("added edges")
            .iter()
            .any(|edge| edge["certainty"] == "candidate" && edge["target_symbol"] == "target"),
        "{diff}"
    );

    rhumbly(repo, &["gc"])
        .assert()
        .success()
        .stdout(predicate::str::contains("0 generations"));
    let still_available = report(repo, &["diff", "1", "2", "--format", "json"]);
    assert_eq!(still_available["status"], "available");

    rhumbly(repo, &["gc", "--keep-generations", "1"])
        .assert()
        .success();
    let unavailable = report(repo, &["diff", "1", "2", "--format", "json"]);
    assert_eq!(unavailable["status"], "unavailable");
    assert_eq!(
        unavailable["unavailable_generations"],
        serde_json::json!([1])
    );
}

#[test]
fn diff_of_same_generation_returns_an_empty_result() {
    let directory = secure_dir();
    let repo = directory.path();
    fs::write(
        repo.join("main.rs"),
        "fn caller() { target(); }\nfn target() {}\n",
    )
    .expect("write fixture");
    rhumbly(repo, &["index"]).assert().success();

    let diff = report(repo, &["diff", "1", "1", "--format", "json"]);
    assert_eq!(diff["status"], "available");
    assert!(
        diff["symbols"]["added"]
            .as_array()
            .expect("added")
            .is_empty()
    );
    assert!(
        diff["symbols"]["removed"]
            .as_array()
            .expect("removed")
            .is_empty()
    );
    assert!(
        diff["symbols"]["changed"]
            .as_array()
            .expect("changed")
            .is_empty()
    );
    assert!(
        diff["edges"]["added"]
            .as_array()
            .expect("added edges")
            .is_empty()
    );
    assert!(
        diff["edges"]["removed"]
            .as_array()
            .expect("removed edges")
            .is_empty()
    );
}

#[test]
fn diff_packs_changes_to_the_complete_byte_budget() {
    let directory = secure_dir();
    let repo = directory.path();
    fs::write(repo.join("target.rs"), "fn target() {}\n").expect("initial target");
    for index in 0..40 {
        fs::write(
            repo.join(format!("caller_{index}.rs")),
            format!("fn caller_{index}() {{ target(); }}\n"),
        )
        .expect("write caller");
    }
    rhumbly(repo, &["index"]).assert().success();
    fs::write(repo.join("target.rs"), "fn target() { let _ = 0; }\n").expect("changed target");
    rhumbly(repo, &["index"]).assert().success();
    for format in ["json", "jsonl", "compact"] {
        let result = rhumbly(repo, &["diff", "--format", format, "--budget", "1280"])
            .assert()
            .success();
        let bytes = &result.get_output().stdout;
        assert!(bytes.len() <= 1280);
        if format != "compact" {
            let report: Value = serde_json::from_slice(bytes).expect("diff");
            assert_eq!(report["truncated"], true);
            assert!(
                report["notices"][0]
                    .as_str()
                    .is_some_and(|text| text.starts_with("showing "))
            );
            assert!(
                !report["symbols"]["changed"]
                    .as_array()
                    .expect("changed symbols")
                    .is_empty()
            );
        }
    }
}

#[test]
fn diff_keeps_same_key_overloads_across_identical_generations() {
    let directory = secure_dir();
    let repo = directory.path();
    fs::write(
        repo.join("Library.cs"),
        "class Library { void Read(int value) {} void Read(string value) {} }\n",
    )
    .expect("write overloads");
    rhumbly(repo, &["index"]).assert().success();
    rhumbly(repo, &["index"]).assert().success();

    let diff = report(repo, &["diff", "--format", "json"]);
    assert_eq!(diff["status"], "available", "{diff}");
    assert_ne!(diff["from_generation"], diff["to_generation"]);
    assert_eq!(
        diff["symbols"],
        serde_json::json!({"added": [], "removed": [], "changed": []})
    );
}

#[test]
fn diff_pairs_shared_overloads_and_keeps_true_additions_and_removals() {
    let directory = secure_dir();
    let repo = directory.path();
    fs::write(
        repo.join("Library.cs"),
        "class Library { void Read(int item) {} void Read(string item, int second) {} void Save(int item) {} void Save(string item, int second) {} }\n",
    )
    .expect("write initial overloads");
    rhumbly(repo, &["index"]).assert().success();
    fs::write(
        repo.join("Library.cs"),
        "class Library { void Read(int item) {} void Read(double item, int second, int third) {} void Read(bool item, int second, int third, int fourth) {} void Save(int item) {} }\n",
    )
    .expect("write changed overloads");
    rhumbly(repo, &["index"]).assert().success();

    let diff = report(repo, &["diff", "--format", "json"]);
    for (section, name, arity) in [("added", "Read", 4), ("removed", "Save", 2)] {
        let symbols = diff["symbols"][section].as_array().expect("symbols");
        assert_eq!(symbols.len(), 1, "{diff}");
        assert_eq!(symbols[0]["name"], name);
        assert!(
            symbols[0]["signature"]
                .as_str()
                .expect("signature")
                .contains(&format!("params=Some({arity})..Some({arity})")),
            "{diff}"
        );
    }
    let changed = diff["symbols"]["changed"]
        .as_array()
        .expect("changed symbols");
    let changed_signatures: Vec<_> = changed
        .iter()
        .filter(|pair| pair["signature_changed"] == true)
        .collect();
    assert_eq!(changed_signatures.len(), 1, "{diff}");
    assert_eq!(changed_signatures[0]["after"]["name"], "Read");
}

#[test]
fn incomplete_diff_names_its_cause_and_still_compares_symbols() {
    let directory = secure_dir();
    let repo = directory.path();
    for index in 0..65 {
        fs::write(repo.join(format!("t{index}.rs")), "fn common() {}\n").expect("write target");
    }
    fs::write(repo.join("main.rs"), "fn start() { common(); }\n").expect("write source");
    rhumbly(repo, &["index"]).assert().success();
    fs::write(
        repo.join("main.rs"),
        "fn start() { common(); }\nfn probe() {}\n",
    )
    .expect("write changed source");
    rhumbly(repo, &["index"]).assert().success();

    let diff = report(repo, &["diff", "--format", "json"]);
    assert_eq!(diff["status"], "incomplete", "{diff}");
    assert_eq!(diff["symbols"]["added"][0]["name"], "probe", "{diff}");
    let result = rhumbly(repo, &["diff"]).assert().success();
    let text = String::from_utf8_lossy(&result.get_output().stdout).into_owned();
    assert!(text.contains("symbol added probe main.rs"), "{text}");
    assert!(
        text.contains(
            "edges not compared: candidate fan-out capped: a call name has 65 or more definitions"
        ),
        "{text}"
    );
    assert!(text.contains("rhumbly impact --base"), "{text}");
    assert!(!text.contains("raise --limit"), "{text}");

    let limited = rhumbly(repo, &["diff", "--limit", "1", "--budget", "600"])
        .assert()
        .success();
    assert!(limited.get_output().stdout.len() <= 600);
}
