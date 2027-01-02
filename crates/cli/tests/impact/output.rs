use super::*;

#[test]
fn all_output_formats_respect_the_hard_byte_budget() {
    let repo = repo(&[("change.rs", BEFORE), ("caller.rs", CALLERS)]);
    indexed_change(repo.path());
    for format in ["compact", "json", "jsonl"] {
        let args = [
            "impact", "--depth", "2", "--format", format, "--budget", "512",
        ];
        let result = rhumbly(repo.path(), &args).assert().success();
        let stdout = &result.get_output().stdout;
        let rerun = rhumbly(repo.path(), &args).assert().success();
        assert_eq!(stdout, &rerun.get_output().stdout, "{format}");
        assert!(!stdout.is_empty() && stdout.len() <= 512, "{format}");
        assert!(
            String::from_utf8_lossy(stdout).contains("rhumbly.impact.v2"),
            "{format}"
        );
        if format == "json" {
            let impact: Value = serde_json::from_slice(stdout).expect("parse budgeted report");
            assert!(has_reason(&impact, "truncated"));
            assert_eq!(
                impact["test_recommendation"]["scope"],
                "full_suite_recommended"
            );
            for section in [
                "changed_files",
                "changed_symbols",
                "affected_contracts",
                "dependents",
                "tests",
            ] {
                assert!(impact[section].is_array(), "{section}");
            }
        }
    }
}

#[test]
fn mcp_impact_returns_the_same_report_as_the_cli() {
    let repo = repo(&[
        ("change.rs", "pub fn change() -> i32 { 1 }"),
        ("caller.rs", CALLERS),
    ]);
    write(repo.path(), "change.rs", "pub fn change() -> i64 { 2 }");
    rhumbly(repo.path(), &["index"]).assert().success();
    let request = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "impact", "arguments": {"base": "HEAD", "depth": 2}},
    });
    let execution = rhumbly(repo.path(), &["mcp"])
        .write_stdin(format!("{request}\n"))
        .assert()
        .success();
    let response: Value =
        serde_json::from_slice(&execution.get_output().stdout).expect("MCP message");
    assert_eq!(response["result"]["isError"], false);
    let contents = response["result"]["content"][0]["text"]
        .as_str()
        .expect("MCP report");
    let result: Value = serde_json::from_str(contents).expect("impact report");
    assert_eq!(
        entries(&result, "affected_contracts")[0]["kind"],
        "signature_changed"
    );
    assert_eq!(result, report(repo.path(), &["--depth", "2"]));
}

#[test]
fn budget_notice_is_exposed_in_cli_json_and_mcp() {
    let repo = repo(&[("change.rs", BEFORE), ("caller.rs", CALLERS)]);
    indexed_change(repo.path());
    let cli = report(repo.path(), &["--budget", "1024", "--depth", "2"]);
    assert!(entries(&cli, "tests").is_empty(), "{cli}");
    assert!(
        !entries(&cli["test_recommendation"], "reasons")
            .contains(&Value::from("no_impacted_tests_found")),
        "{cli}"
    );
    let notices = entries(&cli, "notices");
    assert!(
        notices.iter().any(|notice| {
            notice.as_str().is_some_and(|text| {
                text.contains("showing") && text.contains(" of ") && text.contains("--budget")
            })
        }),
        "{cli}"
    );

    let request = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {
            "name": "impact",
            "arguments": {"base": "HEAD", "depth": 2, "budget": 1024}
        }
    });
    let mcp = rhumbly(repo.path(), &["mcp"])
        .write_stdin(format!("{request}\n"))
        .assert()
        .success();
    let response: Value = serde_json::from_slice(&mcp.get_output().stdout).expect("MCP result");
    assert_eq!(response["result"]["isError"], false, "{response}");
    let payload = response["result"]["content"][0]["text"]
        .as_str()
        .expect("report");
    let mcp: Value = serde_json::from_str(payload).expect("impact report");
    assert_eq!(entries(&mcp, "notices"), notices);
}

#[test]
fn budget_below_required_metadata_fails_without_a_partial_report() {
    let repo = repo(&[("change.rs", BEFORE)]);
    for format in ["compact", "json", "jsonl"] {
        rhumbly(
            repo.path(),
            &["impact", "--format", format, "--budget", "1"],
        )
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "cannot fit the required report metadata",
        ));
    }
}

#[test]
fn compact_truncation_preserves_the_budget_and_reports_an_omission() {
    let path = format!(
        "{}/{}.rs",
        "long_directory".repeat(12),
        "long_source_name".repeat(10)
    );
    let repo = repo(&[(&path, "fn change_on_a_long_path() { old(); }\n")]);
    write(repo.path(), &path, "fn change_on_a_long_path() {}\n");

    let full = rhumbly(repo.path(), &["impact", "--format", "compact"])
        .assert()
        .success();
    assert!(String::from_utf8_lossy(&full.get_output().stdout).contains(&path));
    let bounded = rhumbly(
        repo.path(),
        &["impact", "--format", "compact", "--budget", "640"],
    )
    .assert()
    .success();
    let stdout = &bounded.get_output().stdout;
    assert!(stdout.len() <= 640);
    let text = std::str::from_utf8(stdout).expect("valid UTF-8");
    assert!(text.ends_with('\n'));
    assert!(!text.contains(&path));
    let first = text.lines().next().expect("compact truncation notice");
    assert!(
        first.contains("0 of 1") && first.contains("--budget"),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|line| line.starts_with("uncertainty truncated"))
    );
}

#[test]
fn dependents_limit_bounds_the_report_without_dangling_test_references() {
    let repo = repo(&[("change.rs", BEFORE), ("caller.rs", CALLERS)]);
    indexed_change(repo.path());

    let impact = report(repo.path(), &["--depth", "2", "--limit", "1"]);
    let dependents = entries(&impact, "dependents");
    assert_eq!(dependents.len(), 1);
    assert_eq!(dependents[0]["name"], "direct");
    assert!(entries(&impact, "tests").is_empty());
    assert!(
        entries(&impact, "uncertainty")
            .iter()
            .any(|item| item["reason"] == "truncated" && item["detail"] == "dependents_limit")
    );
}

#[test]
fn strict_mode_accepts_a_fresh_index() {
    let repo = repo(&[("change.rs", BEFORE), ("caller.rs", CALLERS)]);
    indexed_change(repo.path());

    let impact = report(repo.path(), &["--strict"]);
    assert_eq!(impact["freshness"], "fresh");
    assert_eq!(entries(&impact, "dependents")[0]["name"], "direct");
    assert!(!has_reason(&impact, "stale_index"));
}

#[test]
fn direct_callers_from_all_roots_rank_before_transitive_callers() {
    let repo = repo(&[
        ("a.rs", "fn a_root() -> i32 { 1 }\n"),
        ("z.rs", "fn z_root() -> i32 { 1 }\n"),
        ("a_caller.rs", "fn transitive() { first(); }\n"),
        ("b_caller.rs", "fn first() { a_root(); }\n"),
        ("z_caller.rs", "fn second() { z_root(); }\n"),
    ]);
    write(repo.path(), "a.rs", "fn a_root() -> i32 { 2 }\n");
    write(repo.path(), "z.rs", "fn z_root() -> i32 { 2 }\n");
    rhumbly(repo.path(), &["index"]).assert().success();

    let impact = report(repo.path(), &["--depth", "2", "--limit", "2"]);
    let callers: Vec<_> = entries(&impact, "dependents")
        .iter()
        .map(|dependent| dependent["name"].as_str().expect("caller name"))
        .collect();
    assert_eq!(callers, ["first", "second"]);
    assert!(
        entries(&impact, "uncertainty")
            .iter()
            .any(|item| item["reason"] == "truncated" && item["detail"] == "dependents_limit")
    );
}

#[test]
fn tight_budget_preserves_the_test_and_removes_the_helper_dependent() {
    let repo = repo(&[("change.rs", BEFORE), ("caller.rs", CALLERS)]);
    indexed_change(repo.path());

    let mut expected = report(repo.path(), &["--depth", "2"]);
    expected["dependents"]
        .as_array_mut()
        .expect("dependents")
        .retain(|dependent| dependent["name"] != "direct");
    expected["uncertainty"]
        .as_array_mut()
        .expect("uncertainty")
        .push(serde_json::json!({"reason": "truncated", "detail": "budget"}));
    expected["test_recommendation"]["reasons"]
        .as_array_mut()
        .expect("recommendation reasons")
        .push(serde_json::json!("truncated_dependents"));
    // Allow room for the budget notice while keeping the helper outside the budget.
    let budget = (serde_json::to_vec(&expected)
        .expect("serialize report")
        .len()
        + 120)
        .to_string();

    let impact = report(repo.path(), &["--depth", "2", "--budget", &budget]);
    let dependents = entries(&impact, "dependents");
    assert_eq!(dependents.len(), 1);
    let tests = entries(&impact, "tests");
    assert_eq!(tests.len(), 1);
    let test = test_dependent(&impact, &tests[0]);
    assert_eq!(test["name"], "indirect");
    assert_eq!(entries(&entries(test, "impact_paths")[0], "links").len(), 2);
    assert!(has_reason(&impact, "truncated"));
}

#[test]
fn default_compact_budget_keeps_all_tests_that_fit_the_rendered_report() {
    let callers: String = (0..24)
        .map(|index| format!("#[test]\nfn reads_{index:02}() {{ change(); }}\n"))
        .collect();
    let repo = repo(&[("change.rs", BEFORE), ("caller.rs", &callers)]);
    indexed_change(repo.path());

    for args in [&["impact"][..], &["tests", "--affected"][..]] {
        let result = rhumbly(repo.path(), args).assert().success();
        let stdout = &result.get_output().stdout;
        assert!(stdout.len() <= 16_384);
        let text = std::str::from_utf8(stdout).expect("valid UTF-8");
        let count = text
            .lines()
            .filter(|line| line.starts_with("test "))
            .count();
        assert_eq!(count, 24, "{text}");
        assert!(!text.contains("uncertainty truncated"), "{text}");
    }
}
