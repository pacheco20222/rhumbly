use super::*;

#[test]
fn qualified_namespace_lookup_grounds_only_the_last_segment() {
    let repo = tempdir().expect("create workspace");
    let fixtures = [
        ("block.cs", "namespace Outer /* parent */ . Inner {}"),
        ("scoped.cs", "namespace Outer.Inner;"),
        ("example.php", "<?php namespace Outer\\Inner;"),
    ];
    for (path, source) in fixtures {
        fs::write(repo.path().join(path), source).expect("write namespace");
    }
    rhumbly(repo.path(), &["index"]).assert().success();

    for query in ["Outer.Inner", "Outer::Inner", r"Outer\Inner"] {
        let report = report(
            repo.path(),
            &["symbol", query, "--kind", "namespace", "--format", "json"],
        );
        assert_eq!(hits(&report).len(), fixtures.len());
        for (path, source) in fixtures {
            let hit = hits(&report)
                .iter()
                .find(|hit| hit["path"] == path)
                .expect("namespace result for fixture");
            let start = source.find("Inner").expect("last segment");
            assert_eq!(hit["name"], "Inner");
            assert_eq!(hit["qualified_name"], "Outer.Inner");
            assert_eq!(hit["name_range"], json!({"start": start, "end": start + 5}));
        }
    }
}

fn index_many_definitions(repo: &Path, count: usize) {
    fs::write(repo.join("many.rs"), "fn needle() {}\n".repeat(count)).expect("write definitions");
    rhumbly(repo, &["index"]).assert().success();
}

#[test]
fn candidate_cap_distinguishes_exact_capacity_from_overflow() {
    let repo = tempdir().expect("create workspace");
    for (count, cap_hit) in [(10_000, false), (10_001, true)] {
        index_many_definitions(repo.path(), count);
        let result = report(
            repo.path(),
            &["symbol", "Absent.needle", "--format", "json"],
        );
        assert!(hits(&result).is_empty());
        assert_eq!(result["truncation"]["omitted_is_lower_bound"], cap_hit);
        assert_eq!(result["truncation"]["candidate_cap_hit"], cap_hit);
        assert_eq!(
            result["truncation"]["reason"],
            if cap_hit {
                json!("candidate_cap")
            } else {
                Value::Null
            },
        );
    }
}

#[test]
fn result_bounds_take_precedence_over_candidate_cap() {
    let repo = tempdir().expect("create workspace");
    index_many_definitions(repo.path(), 10_001);
    for (bound, reason, returned) in [("--limit", "limit", 1), ("--budget", "budget", 0)] {
        let result = report(
            repo.path(),
            &["symbol", "needle", bound, "1", "--format", "json"],
        );

        assert_eq!(hits(&result).len(), returned);
        assert_eq!(result["truncation"]["reason"], reason);
        assert_eq!(result["truncation"]["candidate_cap_hit"], true);
        assert_eq!(result["truncation"]["omitted_is_lower_bound"], true);
    }
}

#[test]
fn kind_filter_finds_a_match_after_more_than_a_cap_of_other_kinds() {
    let repo = tempdir().expect("create workspace");
    fs::write(repo.path().join("z_target.rs"), "struct needle;").expect("write target");
    index_many_definitions(repo.path(), 10_001);
    let result = report(
        repo.path(),
        &["symbol", "needle", "--kind", "struct", "--format", "json"],
    );

    assert_eq!(hits(&result).len(), 1);
    assert_eq!(hits(&result)[0]["path"], "z_target.rs");
    assert_eq!(result["truncation"]["candidate_cap_hit"], false);
}

#[test]
fn result_bounds_leave_lower_ranked_stale_candidates_unexamined() {
    let repo = indexed_repo();
    fs::write(repo.path().join("second.cs"), "class Replaced {}").expect("edit");
    for (bound, reason, returned, unexamined) in
        [("--limit", "limit", 1, 1), ("--budget", "budget", 0, 2)]
    {
        let result = report(
            repo.path(),
            &[
                "symbol",
                "Repository",
                "--kind",
                "class",
                bound,
                "1",
                "--format",
                "json",
            ],
        );

        assert_eq!(result["snapshot"]["freshness"], "stale");
        assert_eq!(hits(&result).len(), returned);
        if let Some(hit) = hits(&result).first() {
            assert_eq!(hit["path"], "first.cs");
        }
        assert_eq!(result["truncation"]["reason"], reason);
        assert_eq!(result["coverage"]["unexamined_candidates"], unexamined);
        assert_eq!(result["truncation"]["omitted_is_lower_bound"], true);
        rhumbly(
            repo.path(),
            &[
                "symbol",
                "Repository",
                "--kind",
                "class",
                bound,
                "1",
                "--strict",
            ],
        )
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("run `rhumbly index`"));
    }
}

#[test]
fn missing_extractions_warn_and_refuse_strict_queries_only_in_scope() {
    let repo = indexed_repo();
    fs::write(repo.path().join("large.cs"), " ".repeat(1_048_577)).expect("write oversized source");
    rhumbly(repo.path(), &["index"]).assert().success();

    let result = rhumbly(
        repo.path(),
        &["symbol", "Refresh", "--lang", "csharp", "--format", "json"],
    )
    .assert()
    .success()
    .stderr(predicate::str::contains(
        "missing extractions for 1 of 3 csharp files",
    ));
    let report: Value = serde_json::from_slice(&result.get_output().stdout).expect("parse report");
    assert_eq!(report["snapshot"]["freshness"], "partial");
    assert_eq!(report["coverage"]["languages"]["csharp"]["files"], 3);
    assert_eq!(report["coverage"]["languages"]["csharp"]["extracted"], 2);

    rhumbly(repo.path(), &["symbol", "Refresh", "--strict"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("run `rhumbly index`"));
    rhumbly(
        repo.path(),
        &["symbol", "Refresh", "--strict", "--lang", "rust"],
    )
    .assert()
    .success()
    .stderr(predicate::str::is_empty());
}

#[test]
fn help_documents_budget_boundary_for_search_and_symbol() {
    let repo = tempdir().expect("create workspace");
    for command in ["search", "symbol"] {
        rhumbly(repo.path(), &[command, "--help"])
            .assert()
            .success()
            .stdout(predicate::str::contains("results array"))
            .stdout(predicate::str::contains("envelope"))
            .stdout(predicate::str::contains("4096 bytes"));
    }
}

#[test]
fn symbol_help_lists_possible_kind_and_language_values() {
    let repo = tempdir().expect("create workspace");

    let result = rhumbly(repo.path(), &["symbol", "--help"])
        .assert()
        .success();
    let help = std::str::from_utf8(&result.get_output().stdout).expect("UTF-8 help");
    for (option, value) in [("--kind", "namespace"), ("--lang", "rust, csharp, php")] {
        let option_help = help
            .lines()
            .find(|line| line.trim_start().starts_with(option))
            .expect("option in help");
        let (_, possible_values) = option_help
            .split_once("[possible values:")
            .expect("allowed values");
        assert!(
            possible_values.contains(value),
            "{option}: {possible_values}"
        );
    }
}

#[test]
fn symbol_query_limit_is_measured_in_bytes() {
    let repo = indexed_repo();
    let at_limit = "é".repeat(2048);
    let over_limit = format!("{at_limit}x");
    assert!(
        hits(&report(
            repo.path(),
            &["symbol", &at_limit, "--format", "json"]
        ))
        .is_empty()
    );

    rhumbly(repo.path(), &["symbol", &over_limit])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("4096 bytes"));
}

#[test]
fn raw_rust_impl_types_ground_after_whitespace_normalization() {
    let repo = tempdir().expect("create workspace");
    let source = "impl Trait for (u8,   u16) {}";
    fs::write(repo.path().join("types.rs"), source).expect("write impl");
    rhumbly(repo.path(), &["index"]).assert().success();

    let result = report(
        repo.path(),
        &["symbol", "(u8, u16)", "--kind", "impl", "--format", "json"],
    );

    let start = source.find('(').expect("type starts with a parenthesis");
    let end = source.find(')').expect("type ends with a parenthesis") + 1;
    assert_eq!(hits(&result).len(), 1);
    assert_eq!(hits(&result)[0]["name"], "(u8, u16)");
    assert_eq!(
        hits(&result)[0]["name_range"],
        json!({"start": start, "end": end})
    );
}

#[test]
fn index_json_reports_new_symbols_and_large_extraction_skips() {
    let repo = tempdir().expect("create workspace");
    fs::write(repo.path().join("small.rs"), "fn needle() {}").expect("write Rust source");
    fs::write(repo.path().join("large.rs"), " ".repeat(1_048_577))
        .expect("write large Rust source");

    let result = report(repo.path(), &["index", "--format", "json"]);

    assert_eq!(result["new_symbols"], 1);
    assert_eq!(result["extraction_skipped_large"], 1);
    assert!(result.get("symbols").is_none());
}
