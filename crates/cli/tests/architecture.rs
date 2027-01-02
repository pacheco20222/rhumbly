#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use std::{fs, path::Path, process};

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

fn rhumbly(repo: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rhumbly"));
    command.args(args).arg("--repo").arg(repo);
    command
}

fn indexed_repo(files: &[(&str, &str)]) -> TempDir {
    let repo = tempdir().expect("create workspace");
    for (path, source) in files {
        let file = repo.path().join(path);
        fs::create_dir_all(file.parent().expect("fixture directory")).expect("create directory");
        fs::write(file, source).expect("write fixture");
    }
    rhumbly(repo.path(), &["index"]).assert().success();
    repo
}

fn output(repo: &Path, format: &str, args: &[&str]) -> String {
    let result = rhumbly(
        repo,
        &["architecture", "--level", "module", "--format", format],
    )
    .args(args)
    .assert()
    .success();
    String::from_utf8(result.get_output().stdout.clone()).expect("UTF-8 report")
}

fn report(repo: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&output(repo, "json", args)).expect("architecture report")
}

fn graph_repo() -> TempDir {
    indexed_repo(&[
        ("entry/main.rs", "fn main() { alpha(); }"),
        ("a/lib.rs", "fn alpha() { beta(); build!(); missing(); }"),
        (
            "b/lib.rs",
            "fn beta() { alpha(); } macro_rules! build { () => {} }",
        ),
        ("island/lib.rs", "fn island() {}"),
    ])
}

#[test]
fn architecture_reports_cross_module_call_evidence_cycles_and_entrypoints() {
    let repo = graph_repo();
    let result = report(repo.path(), &[]);
    assert_eq!(result["schema"], "rhumbly.architecture.v1");
    assert_eq!(result["level"], "module");
    assert_eq!(result["cycles"], json!([["a", "b"]]));
    assert_eq!(result["entrypoints"], json!(["entry", "island"]));
    assert_eq!(
        result["fan_in"],
        json!([{"path": "a", "degree": 2}, {"path": "b", "degree": 1}])
    );
    assert_eq!(
        result["fan_out"],
        json!([{"path": "a", "degree": 1}, {"path": "b", "degree": 1}, {"path": "entry", "degree": 1}])
    );

    let edges = result["edges"].as_array().expect("edges");
    assert_eq!(edges.len(), 3);
    let edge = edges
        .iter()
        .find(|edge| edge["source"] == "a" && edge["target"] == "b")
        .expect("cross-module edge a → b");
    assert_eq!(edge["evidence_count"], 2);
    assert_eq!(edge["candidate"], 1);
    assert_eq!(edge["inferred"], 1);
    let evidence = edge["evidence"].as_array().expect("evidence samples");
    assert_eq!(evidence.len(), 2);
    for sample in evidence {
        assert_eq!(sample["call_site"]["path"], "a/lib.rs");
        assert_eq!(sample["target"]["path"], "b/lib.rs");
        for anchor in [&sample["call_site"], &sample["target"]] {
            assert!(
                anchor["file_hash"]
                    .as_str()
                    .is_some_and(|hash| !hash.is_empty())
            );
            assert!(
                anchor["extractor"]
                    .as_str()
                    .is_some_and(|extractor| !extractor.is_empty())
            );
            let range = &anchor["byte_range"];
            assert!(range["start"].as_u64().expect("start") < range["end"].as_u64().expect("end"));
        }
    }
}

#[test]
fn architecture_handles_empty_and_single_module_workspaces() {
    for (files, modules, entrypoints) in [
        (&[][..], json!([]), json!([])),
        (
            &[("lib.rs", "fn alpha() { beta(); } fn beta() {}")][..],
            json!([{"path": ".", "files": 1, "code_files": 1}]),
            json!(["."]),
        ),
    ] {
        let repo = indexed_repo(files);
        let result = report(repo.path(), &[]);
        assert_eq!(result["freshness"], "fresh");
        assert_eq!(result["modules"], modules);
        assert_eq!(result["edges"], json!([]));
        assert_eq!(result["cycles"], json!([]));
        assert_eq!(result["entrypoints"], entrypoints);
    }
}

#[test]
fn architecture_bounds_report_collections() {
    let repo = graph_repo();
    let result = report(repo.path(), &["--limit", "1"]);
    for key in [
        "modules",
        "edges",
        "cycles",
        "entrypoints",
        "fan_in",
        "fan_out",
    ] {
        assert!(
            result[key].as_array().expect(key).len() <= 1,
            "{key} exceeded the requested limit"
        );
    }
    assert_eq!(result["truncation"]["truncated"], true);
    assert!(
        !result["truncation"]["reasons"]
            .as_array()
            .expect("truncation reasons")
            .is_empty()
    );
}

#[test]
fn architecture_strict_refuses_changed_indexed_source() {
    let repo = graph_repo();
    fs::write(repo.path().join("a/lib.rs"), "fn updated() {}").expect("edit indexed source");

    assert_eq!(report(repo.path(), &[])["freshness"], "stale");
    rhumbly(repo.path(), &["architecture", "--strict"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::contains("stale").and(predicate::str::contains("run `rhumbly index`")),
        );
}

#[test]
fn architecture_output_is_deterministic_in_each_format() {
    let repo = graph_repo();
    for format in ["compact", "json", "jsonl"] {
        let first = output(repo.path(), format, &[]);
        assert_eq!(first, output(repo.path(), format, &[]), "{format}");
        if format == "compact" {
            for heading in [
                "architecture: module",
                "largest:",
                "cycle of 2:",
                "entrypoints:",
                "use --full",
            ] {
                assert!(first.contains(heading), "missing {heading}:\n{first}");
            }
            let full = output(repo.path(), format, &["--full"]);
            assert_eq!(full, output(repo.path(), format, &["--full"]));
            for heading in ["architecture: module", "module a", "cycle:", "entrypoint:"] {
                assert!(full.contains(heading), "missing {heading}:\n{full}");
            }
        }
        if format == "jsonl" {
            assert_eq!(first.lines().count(), 1);
            let record: Value = serde_json::from_str(&first).expect("JSONL record");
            assert_eq!(record, report(repo.path(), &[]));
        }
    }
}

#[test]
fn architecture_reports_an_unindexed_workspace_as_unavailable() {
    let repo = tempdir().expect("create workspace");
    let result = report(repo.path(), &[]);
    assert_eq!(result["freshness"], "unavailable");
    assert!(result["generation"].is_null());
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = process::Command::new("git")
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .current_dir(repo)
        .env("GIT_AUTHOR_NAME", "Rhumbly")
        .env("GIT_AUTHOR_EMAIL", "rhumbly@example.test")
        .env("GIT_COMMITTER_NAME", "Rhumbly")
        .env("GIT_COMMITTER_EMAIL", "rhumbly@example.test")
        .env("GIT_AUTHOR_DATE", "2024-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2024-01-01T00:00:00Z")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("git stdout")
        .trim()
        .to_owned()
}

#[test]
fn architecture_requires_the_selected_revision_to_match_the_published_generation() {
    let repo = tempdir().expect("create workspace");
    let path = repo.path();
    git(path, &["init", "-q"]);
    let tree = git(path, &["write-tree"]);
    let previous = git(path, &["commit-tree", &tree, "-m", "previous"]);
    let current = git(
        path,
        &["commit-tree", &tree, "-p", &previous, "-m", "current"],
    );
    git(path, &["update-ref", "HEAD", &current]);
    rhumbly(path, &["index"]).assert().success();

    assert_eq!(report(path, &["--rev", "HEAD"]), report(path, &[]));
    rhumbly(path, &["architecture", "--rev", &previous])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "requested revision is unavailable",
        ));
}
