use super::*;

#[test]
fn exposed_signature_changes_report_contract_evidence() {
    for (path, previous, current) in [
        (
            "library.rs",
            "pub fn read() -> u32 { 1 }",
            "pub fn read() -> u64 { 1 }",
        ),
        (
            "Library.cs",
            "public class Library { public uint Read() { return 1; } }",
            "public class Library { public ulong Read() { return 1; } }",
        ),
        (
            "Library.php",
            "<?php class Library { public function read(): int { return 1; } }",
            "<?php class Library { public function read(): float { return 1; } }",
        ),
    ] {
        let repo = repo(&[(path, previous)]);
        write(repo.path(), path, current);
        rhumbly(repo.path(), &["index"]).assert().success();
        let impact = report(repo.path(), &[]);
        let contract = entries(&impact, "affected_contracts")
            .iter()
            .find(|contract| contract["kind"] == "signature_changed")
            .expect("signature change");
        assert_eq!(contract["change"], "modified", "{path}");
        assert_eq!(contract["path"], path);
        assert_eq!(contract["revision"], "worktree");
        assert_eq!(contract["certainty"], "explicit");
        assert_eq!(contract["file_hash"].as_str().expect("hash").len(), 64);
        assert!(contract["byte_range"]["end"].as_u64() > contract["byte_range"]["start"].as_u64());
        assert!(
            contract["extractor"]
                .as_str()
                .expect("extractor")
                .starts_with("rhumbly.treesitter.")
        );
        assert_recommendation(&impact, "contract_breaking_change");
        assert_eq!(
            impact["test_recommendation"]["scope"], "full_suite_recommended",
            "{path}"
        );
    }
}

#[test]
fn private_body_change_retains_candidate_tests_without_an_affected_contract() {
    let repo = repo(&[("change.rs", BEFORE), ("caller.rs", CALLERS)]);
    indexed_change(repo.path());
    let impact = report(repo.path(), &["--depth", "2"]);
    assert_eq!(
        entries(&impact, "changed_symbols")[0]["contract_change"],
        "body_only"
    );
    assert!(entries(&impact, "affected_contracts").is_empty());
    assert_eq!(entries(&impact, "tests").len(), 1);
    assert_eq!(
        impact["test_recommendation"]["scope"],
        "full_suite_recommended"
    );
    assert!(!entries(&impact["test_recommendation"], "reasons").is_empty());
}

#[test]
fn unavailable_index_still_recommends_the_full_suite() {
    let repo = repo(&[("change.rs", BEFORE)]);
    write(repo.path(), "change.rs", "fn change() -> i32 { 2 }\n");
    let impact = report(repo.path(), &[]);
    assert_eq!(impact["freshness"], "unavailable");
    assert_eq!(
        impact["test_recommendation"]["scope"],
        "full_suite_recommended"
    );
    assert!(!entries(&impact["test_recommendation"], "reasons").is_empty());
}

#[test]
fn partial_stale_and_unsupported_coverage_have_explicit_reasons() {
    let repo = repo(&[("library.rs", "fn read() {}"), ("config.txt", "old")]);
    write(repo.path(), "library.rs", "fn read() { broken( }");
    rhumbly(repo.path(), &["index"]).assert().success();
    let partial = report(repo.path(), &[]);
    assert_eq!(partial["freshness"], "partial");
    assert_recommendation(&partial, "partial_or_stale_index");

    write(repo.path(), "library.rs", "fn read() { next(); }");
    let stale = report(repo.path(), &[]);
    assert_eq!(stale["freshness"], "stale");
    assert_recommendation(&stale, "partial_or_stale_index");

    write(repo.path(), "config.txt", "new");
    rhumbly(repo.path(), &["index"]).assert().success();
    assert_recommendation(
        &report(repo.path(), &[]),
        "unsupported_language_or_dynamic_calls",
    );
    assert_recommendation(
        &report(repo.path(), &["--limit", "1"]),
        "truncated_dependents",
    );
}

fn assert_recommendation(report: &Value, reason: &str) {
    assert_eq!(
        report["test_recommendation"]["scope"],
        "full_suite_recommended"
    );
    assert!(
        entries(&report["test_recommendation"], "reasons").contains(&Value::from(reason)),
        "{report}"
    );
}

#[test]
fn mcp_tests_matches_the_cli_and_impact_recommendation() {
    let repo = repo(&[("library.rs", "pub fn read() -> u32 { 1 }")]);
    write(repo.path(), "library.rs", "pub fn read() -> u64 { 1 }");
    rhumbly(repo.path(), &["index"]).assert().success();
    let args = ["tests", "--affected", "--format", "json"];
    let cli = rhumbly(repo.path(), &args).assert().success();
    let expected: Value = serde_json::from_slice(&cli.get_output().stdout).expect("CLI report");
    let request = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "tests", "arguments": {"affected": true}},
    });
    let mcp = rhumbly(repo.path(), &["mcp"])
        .write_stdin(format!("{request}\n"))
        .assert()
        .success();
    let response: Value = serde_json::from_slice(&mcp.get_output().stdout).expect("MCP result");
    assert_eq!(response["result"]["isError"], false);
    let payload = response["result"]["content"][0]["text"]
        .as_str()
        .expect("MCP report");
    assert_eq!(
        serde_json::from_str::<Value>(payload).expect("report"),
        expected
    );
    assert_eq!(
        expected["test_recommendation"],
        report(repo.path(), &[])["test_recommendation"]
    );
}

#[test]
fn removed_interface_method_uses_base_evidence() {
    let path = "Reader.cs";
    let before = "public interface Reader { int Read(); }";
    let repo = repo(&[(path, before)]);
    write(repo.path(), path, "public interface Reader {}");
    rhumbly(repo.path(), &["index"]).assert().success();
    let impact = report(repo.path(), &[]);
    let removed = entries(&impact, "affected_contracts")
        .iter()
        .find(|contract| contract["kind"] == "contract_removed")
        .expect("removed method");
    assert_eq!(removed["symbol"], "Reader.Read");
    assert_eq!(removed["change"], "deleted");
    assert_eq!(removed["revision"], impact["base_revision"]);
    assert_eq!(removed["certainty"], "explicit");
    let range = &removed["byte_range"];
    let start = range["start"].as_u64().expect("start") as usize;
    let end = range["end"].as_u64().expect("end") as usize;
    assert_eq!(&before[start..end], "int Read();");
    assert_recommendation(&impact, "contract_breaking_change");
}

#[test]
fn runtime_initializer_only_edits_do_not_change_the_contract() {
    for (path, source, name) in [
        ("lib.rs", "pub static VALUE: u32 = 1;", "VALUE"),
        ("lib.go", "package lib\nvar Value = 1\n", "Value"),
        (
            "lib.php",
            "<?php class Library { public int $Value = 1; }",
            "Value",
        ),
        (
            "lib.ts",
            "class Library { public readonly Value: number = 1; }",
            "Value",
        ),
        ("lib.js", "class Library { static Value = 1; }", "Value"),
        (
            "lib.cs",
            "public class Library { public int Value = 1; }",
            "Value",
        ),
        (
            "lib.cs",
            "public class Library { public int Value { get; set; } = 1; }",
            "Value",
        ),
        (
            "lib.cs",
            "public class Library { public int Other = 0, Value = 1; }",
            "Value",
        ),
    ] {
        let repo = repo(&[(path, source)]);
        write(repo.path(), path, source.replace("= 1", "= 2"));
        let impact = report(repo.path(), &[]);
        let symbol = entries(&impact, "changed_symbols")
            .iter()
            .find(|symbol| symbol["name"] == name)
            .expect("symbol with edited initializer");
        assert_eq!(symbol["contract_change"], "body_only", "{impact}");
        assert!(
            entries(&impact, "affected_contracts").is_empty(),
            "{impact}"
        );
    }
}

#[test]
fn compile_time_constant_value_edits_change_the_contract() {
    for (path, source) in [
        ("lib.rs", "pub const VALUE: u32 = 1;"),
        ("lib.go", "package lib\nconst VALUE = 1\n"),
        (
            "lib.cs",
            "public class Library { public const int VALUE = 1; }",
        ),
        ("lib.php", "<?php class Library { public const VALUE = 1; }"),
    ] {
        let repo = repo(&[(path, source)]);
        write(repo.path(), path, source.replace("= 1", "= 2"));
        let impact = report(repo.path(), &[]);
        assert!(
            entries(&impact, "affected_contracts")
                .iter()
                .any(|contract| {
                    contract["symbol"]
                        .as_str()
                        .expect("symbol")
                        .ends_with("VALUE")
                        && contract["kind"] == "signature_changed"
                }),
            "{path}: {impact}"
        );
    }
}
