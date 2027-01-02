#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use std::{fs, path::Path};

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::Value;
use tempfile::tempdir;

fn rhumbly(repo: &Path, args: &[&str]) -> Command {
    let mut process = Command::new(env!("CARGO_BIN_EXE_rhumbly"));
    process.args(args).arg("--repo").arg(repo);
    process
}

fn indexed_repo() -> tempfile::TempDir {
    let directory = tempdir().expect("create workspace");
    fs::write(
        directory.path().join("main.rs"),
        "fn main() {\n    needle();\n}\n",
    )
    .expect("write source");
    rhumbly(directory.path(), &["index"]).assert().success();
    directory
}

#[test]
fn json_search_reports_envelope_with_grounded_results() {
    let repo = indexed_repo();

    let result = rhumbly(repo.path(), &["search", "needle", "--format", "json"])
        .assert()
        .success()
        .stderr(predicate::str::is_empty());
    let report: Value = serde_json::from_slice(&result.get_output().stdout).expect("parse");

    assert_eq!(report["schema"], "rhumbly.search.v1");
    assert_eq!(report["snapshot"]["freshness"], "fresh");
    assert_eq!(report["snapshot"]["verification"], "examined_files");
    assert_eq!(report["query"]["mode"], "auto");
    assert_eq!(report["budget"]["unit"], "bytes");
    let hit = &report["results"][0];
    assert_eq!(hit["kind"], "content");
    assert_eq!(hit["line"], 2);
    assert_eq!(
        hit["byte_range"],
        serde_json::json!({"start": 16, "end": 22})
    );
    assert_eq!(hit["provenance"]["certainty"], "explicit");
    assert_eq!(report["truncation"]["truncated"], false);
}

#[test]
fn compact_search_prints_hits_then_a_summary_line() {
    let repo = indexed_repo();

    rhumbly(repo.path(), &["search", "needle", "--mode", "literal"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with(
            "main.rs:2:5:     needle();\n-- 1 results generation 1",
        ));
}

#[test]
fn strict_search_refuses_stale_index_with_empty_stdout() {
    let repo = indexed_repo();
    fs::write(repo.path().join("main.rs"), "changed needle\n").expect("edit");

    rhumbly(repo.path(), &["search", "needle", "--format", "json"])
        .assert()
        .success()
        .stderr(predicate::str::is_empty())
        .stdout(
            predicate::str::contains(
                "index is behind the worktree: 0 added, 1 modified, 0 deleted",
            )
            .count(1)
            .and(predicate::str::contains("\"freshness\": \"stale\"")),
        );
    rhumbly(repo.path(), &["search", "needle", "--strict"])
        .assert()
        .failure()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "index is stale for 1 files; run `rhumbly index`",
        ));
}

#[test]
fn errors_exit_one_and_usage_errors_exit_two() {
    let repo = tempdir().expect("create workspace");
    rhumbly(repo.path(), &["search", "x"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "no published index; run `rhumbly index`",
        ));

    let repo = indexed_repo();
    rhumbly(repo.path(), &["search", "(", "--mode", "regex"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty());
    rhumbly(repo.path(), &["search", "x", "--limit", "0"])
        .assert()
        .code(2);
    rhumbly(repo.path(), &["search", "x", "--budget", "2000000"])
        .assert()
        .code(2);
}

fn adversarial_repo() -> tempfile::TempDir {
    let directory = tempdir().expect("create workspace");
    let nested = directory.path().join("d".repeat(40)).join("e".repeat(40));
    fs::create_dir_all(&nested).expect("create nested directory");
    let line = format!("{}needle{}\n", "\u{1}".repeat(60), "\u{7f}".repeat(20));
    for name in ["one", "two", "three"] {
        fs::write(nested.join(name), line.repeat(8)).expect("write source");
    }
    rhumbly(directory.path(), &["index"]).assert().success();
    directory
}

#[test]
fn budget_bounds_serialized_results_in_json_and_jsonl() {
    let repo = adversarial_repo();
    for budget in [400_usize, 1_000, 2_500, 6_000, 16_384] {
        for format in ["json", "jsonl"] {
            let budget_text = budget.to_string();
            let result = rhumbly(
                repo.path(),
                &[
                    "search",
                    "needle",
                    "--format",
                    format,
                    "--budget",
                    &budget_text,
                ],
            )
            .assert()
            .success();
            let stdout = &result.get_output().stdout;
            if format == "jsonl" {
                assert_eq!(stdout.iter().filter(|byte| **byte == b'\n').count(), 1);
            }
            let report: Value = serde_json::from_slice(stdout).expect("parse");
            let results = serde_json::to_string(&report["results"]).expect("serialize");
            assert!(
                results.len() <= budget,
                "{format} {budget}: {}",
                results.len()
            );
            assert_eq!(report["budget"]["limit"], budget);
            assert!(report["budget"]["used"].as_u64().expect("used") <= budget as u64);
        }
    }
}

#[test]
fn a_budget_too_small_for_any_result_prints_a_hint() {
    let repo = adversarial_repo();

    rhumbly(repo.path(), &["search", "needle", "--budget", "400"])
        .assert()
        .success()
        .stderr(predicate::str::contains("admits no result"))
        .stdout(predicate::str::contains("(truncated: budget)"));
}

#[test]
fn compact_output_escapes_control_characters_in_paths_and_snippets() {
    let directory = tempdir().expect("create workspace");
    fs::write(
        directory.path().join("we\nird.txt"),
        "a\t\u{1b}[31m\rneedle\n",
    )
    .expect("write source");
    rhumbly(directory.path(), &["index"]).assert().success();

    let result = rhumbly(directory.path(), &["search", "needle", "--mode", "literal"])
        .assert()
        .success();
    let stdout = String::from_utf8(result.get_output().stdout.clone()).expect("utf8");

    assert!(stdout.starts_with("we\\u{a}ird.txt:1:"), "{stdout}");
    assert!(stdout.contains("a \\u{1b}[31m\\u{d}needle"), "{stdout}");
    assert!(!stdout.contains(['\u{1b}', '\r']));
    assert_eq!(stdout.lines().count(), 2);
}

#[test]
fn compact_search_prints_the_drift_notice_before_results() {
    let repo = indexed_repo();
    fs::write(repo.path().join("main.rs"), "changed needle\n").expect("edit");

    rhumbly(repo.path(), &["search", "needle"])
        .assert()
        .success()
        .stderr(predicate::str::is_empty())
        .stdout(
            predicate::str::starts_with(
                "index is behind the worktree: 0 added, 1 modified, 0 deleted; results can miss them; run `rhumbly index`\n",
            )
            .and(predicate::str::contains("-- 0 results generation 1")),
        );
}

#[test]
fn search_path_flag_filters_default_auto_mode() {
    let repo = indexed_repo();
    fs::create_dir_all(repo.path().join("src/nested")).expect("create source directory");
    fs::write(repo.path().join("src/nested/Match.cs"), "// needle\n").expect("write source");
    rhumbly(repo.path(), &["index"]).assert().success();

    let output = rhumbly(
        repo.path(),
        &[
            "search",
            "--path",
            "src/**/*.cs",
            "needle",
            "--format",
            "json",
        ],
    )
    .assert()
    .success();
    let report: Value = serde_json::from_slice(&output.get_output().stdout).expect("parse");
    let results = report["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["path"], "src/nested/Match.cs");
}
