#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use std::{fs, path::Path};

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::{Value, json};
use tempfile::tempdir;

#[path = "symbols/review.rs"]
mod review;

const FIRST_PART: &str = include_str!("../../adapters/tests/fixtures/csharp/Definitions.cs");
const OTHER_PART: &str = include_str!("../../adapters/tests/fixtures/csharp/OtherPart.cs");

fn rhumbly(repo: &Path, args: &[&str]) -> Command {
    let mut process = Command::new(env!("CARGO_BIN_EXE_rhumbly"));
    process.args(args).arg("--repo").arg(repo);
    process
}

fn indexed_repo() -> tempfile::TempDir {
    let directory = tempdir().expect("create workspace");
    for (path, source) in [
        ("first.cs", FIRST_PART),
        ("second.cs", OTHER_PART),
        ("types.rs", "struct Refresh;\nfn refresh() {}\n"),
        ("symbols.php", "<?php function Refresh() {}\n"),
    ] {
        fs::write(directory.path().join(path), source).expect("write fixture");
    }
    rhumbly(directory.path(), &["index"]).assert().success();
    directory
}

fn report(repo: &Path, args: &[&str]) -> Value {
    let result = rhumbly(repo, args).assert().success();
    serde_json::from_slice(&result.get_output().stdout).expect("parse symbol report")
}

fn hits(report: &Value) -> &[Value] {
    report["results"].as_array().expect("symbol results")
}

#[test]
fn qualified_lookup_returns_both_grounded_overloads() {
    let repo = indexed_repo();
    for query in ["Outer.Inner.Repository.Nested.Refresh", "Nested::Refresh"] {
        let report = report(repo.path(), &["symbol", query, "--format", "json"]);
        assert_eq!(report["schema"], "rhumbly.symbol.v1");
        assert_eq!(report["snapshot"]["freshness"], "fresh");
        assert_eq!(report["coverage"]["languages"]["csharp"]["files"], 2);
        assert_eq!(report["coverage"]["languages"]["csharp"]["extracted"], 2);

        let overloads = hits(&report);
        assert_eq!(overloads.len(), 2);
        for (hit, (line, signature)) in overloads
            .iter()
            .zip([(7, "void Refresh() {}"), (8, "void Refresh(int count) {}")])
        {
            assert_eq!(hit["path"], "first.cs");
            assert_eq!(hit["kind"], "method");
            assert_eq!(
                hit["qualified_name"],
                "Outer.Inner.Repository.Nested.Refresh"
            );
            assert_eq!(hit["language"], "csharp");
            assert_eq!(hit["line"], line);
            assert_eq!(hit["column"], 14);
            assert_eq!(hit["signature"], signature);
            assert_eq!(hit["provenance"]["certainty"], "explicit");
            let start = FIRST_PART.find(signature).expect("signature start");
            assert_eq!(
                hit["byte_range"],
                json!({"start": start, "end": start + signature.len()})
            );
            assert_eq!(
                hit["name_range"],
                json!({"start": start + 5, "end": start + 12})
            );
        }
    }
}

#[test]
fn qualified_lookup_does_not_match_a_partial_container_segment() {
    let repo = indexed_repo();
    let report = report(repo.path(), &["symbol", "sted.Refresh", "--format", "json"]);

    assert!(hits(&report).is_empty());
}

#[test]
fn exact_class_lookup_keeps_both_partial_files_and_filters_a_constructor() {
    let repo = indexed_repo();
    let report = report(
        repo.path(),
        &[
            "symbol",
            "Repository",
            "--kind",
            "class",
            "--format",
            "json",
        ],
    );

    let paths: Vec<_> = hits(&report).iter().map(|hit| &hit["path"]).collect();
    assert_eq!(paths, [&json!("first.cs"), &json!("second.cs")]);
}

#[test]
fn ascii_case_folding_adds_matches_after_exact_case_and_honors_kind_and_language() {
    let repo = indexed_repo();
    let exact = report(repo.path(), &["symbol", "refresh", "--format", "json"]);
    assert_eq!(hits(&exact).len(), 1);
    assert_eq!(hits(&exact)[0]["name"], "refresh");

    let folded = report(
        repo.path(),
        &[
            "symbol",
            "refresh",
            "--ignore-case",
            "--lang",
            "rust",
            "--kind",
            "struct",
            "--kind",
            "function",
            "--format",
            "json",
        ],
    );
    let names: Vec<_> = hits(&folded).iter().map(|hit| &hit["name"]).collect();
    assert_eq!(names, [&json!("refresh"), &json!("Refresh")]);
}

#[test]
fn modified_files_are_excluded_and_strict_lookup_refuses_them() {
    let repo = indexed_repo();
    fs::write(
        repo.path().join("first.cs"),
        format!("{FIRST_PART}\n// changed"),
    )
    .expect("edit");

    let report = report(
        repo.path(),
        &[
            "symbol",
            "Repository",
            "--kind",
            "class",
            "--format",
            "json",
        ],
    );
    assert_eq!(report["snapshot"]["freshness"], "stale");
    assert_eq!(hits(&report).len(), 1);
    assert_eq!(hits(&report)[0]["path"], "second.cs");
    rhumbly(repo.path(), &["symbol", "Repository", "--strict"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("run `rhumbly index`"));
}

#[test]
fn json_and_jsonl_keep_serialized_results_within_budget() {
    let repo = indexed_repo();
    for budget in [400_usize, 1_000, 16_384] {
        for format in ["json", "jsonl"] {
            let result = rhumbly(
                repo.path(),
                &[
                    "symbol",
                    "Refresh",
                    "--format",
                    format,
                    "--budget",
                    &budget.to_string(),
                ],
            )
            .assert()
            .success();
            let stdout = &result.get_output().stdout;
            if format == "jsonl" {
                assert_eq!(stdout.iter().filter(|&&byte| byte == b'\n').count(), 1);
            }
            let report: Value = serde_json::from_slice(stdout).expect("parse report");
            assert!(
                serde_json::to_vec(hits(&report))
                    .expect("serialize results")
                    .len()
                    <= budget
            );
            assert_eq!(report["budget"]["limit"], budget);
            assert!(report["budget"]["used"].as_u64().expect("used") <= budget as u64);
            if budget == 16_384 {
                assert_eq!(hits(&report).len(), 4);
            }
        }
    }
}

#[test]
fn compact_lookup_prints_a_grounded_definition_and_summary() {
    let repo = indexed_repo();

    rhumbly(
        repo.path(),
        &[
            "symbol",
            "Nested.Refresh",
            "--limit",
            "1",
            "--format",
            "compact",
        ],
    )
    .assert()
    .success()
    .stdout(predicate::str::contains("first.cs:7:14"))
    .stdout(predicate::str::contains("Refresh"))
    .stdout(predicate::str::contains("generation 1"));
}

#[test]
fn identical_content_only_returns_symbols_for_the_published_file_language() {
    let repo = tempdir().expect("create workspace");
    for path in ["shared.rs", "shared.cs", "shared.txt"] {
        fs::write(repo.path().join(path), "struct Shared {}\n").expect("write shared content");
    }
    rhumbly(repo.path(), &["index"]).assert().success();

    let report = report(repo.path(), &["symbol", "Shared", "--format", "json"]);
    let file_languages: Vec<_> = hits(&report)
        .iter()
        .map(|hit| (hit["path"].as_str(), hit["language"].as_str()))
        .collect();

    assert_eq!(
        file_languages,
        [
            (Some("shared.cs"), Some("csharp")),
            (Some("shared.rs"), Some("rust")),
        ],
    );
}

#[test]
fn outline_lists_document_symbols_with_their_containers() {
    let repo = indexed_repo();
    let result = report(repo.path(), &["outline", "first.cs", "--format", "json"]);
    assert!(
        hits(&result).iter().any(|hit| {
            hit["name"] == "Refresh"
                && hit["container"] == "Outer.Inner.Repository.Nested"
                && hit["path"] == "first.cs"
        }),
        "{result}"
    );
    assert!(hits(&result).iter().all(|hit| hit["path"] == "first.cs"));
}

#[test]
fn symbol_snippet_includes_the_full_definition_only_when_requested() {
    let repo = tempdir().expect("create workspace");
    let definition = "fn refresh() {\n    let value = 42;\n    consume(value);\n}";
    fs::write(repo.path().join("lib.rs"), definition).expect("write source");
    rhumbly(repo.path(), &["index"]).assert().success();

    let default = report(repo.path(), &["symbol", "refresh", "--format", "json"]);
    assert!(hits(&default)[0].get("snippet").is_none());
    let requested = report(
        repo.path(),
        &["symbol", "refresh", "--snippet", "--format", "json"],
    );
    assert_eq!(
        hits(&requested)[0]["snippet"],
        json!({"text": definition, "truncated": false})
    );
}
