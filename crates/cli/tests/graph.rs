#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use std::{fs, path::Path};

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

fn rhumbly(repo: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rhumbly"));
    command.arg("--repo").arg(repo).args(args);
    command
}

fn indexed_repo() -> TempDir {
    let repo = tempdir().expect("create workspace");
    for (directory, source) in [
        ("a", "fn alpha() { beta(); }"),
        ("b", "fn beta() { alpha(); }"),
    ] {
        let path = repo.path().join(directory);
        fs::create_dir(&path).expect("create fixture directory");
        fs::write(path.join("lib.rs"), source).expect("write fixture");
    }
    rhumbly(repo.path(), &["index"]).assert().success();
    repo
}

fn stdout(mut command: Command) -> String {
    let result = command
        .assert()
        .success()
        .stderr(predicate::str::is_empty());
    String::from_utf8(result.get_output().stdout.clone()).expect("UTF-8 output")
}

fn graph(repo: &Path, mode: &str, format: &str, args: &[&str]) -> String {
    let mut command = rhumbly(repo, &["graph", "--mode", mode, "--format", format]);
    command.args(args);
    stdout(command)
}

#[test]
fn graph_modes_render_the_same_report_in_each_format() {
    let repo = indexed_repo();
    let path = repo.path();
    for (mode, args) in [
        ("summary", &[][..]),
        ("aggregate", &[][..]),
        ("neighborhood", &["--node", "alpha"][..]),
        ("cycles", &[][..]),
    ] {
        let json_output = graph(path, mode, "json", args);
        let report: Value = serde_json::from_str(&json_output).expect("JSON graph report");
        assert_eq!(report["schema"], "rhumbly.graph.v1");
        assert_eq!(report["mode"], mode);
        assert_eq!(report["freshness"], "fresh");
        assert!(report["generation"].is_number());
        match mode {
            "summary" => {
                assert!(report["total_nodes"].as_u64().expect("node count") >= 2);
                assert!(report["total_edges"].as_u64().expect("edge count") >= 2);
            }
            "aggregate" => {
                assert!(!report["clusters"].as_object().expect("clusters").is_empty());
                assert!(!report["edges"].as_array().expect("edges").is_empty());
            }
            "neighborhood" => {
                let nodes = report["nodes"].as_array().expect("nodes");
                assert!(
                    nodes.iter().any(|node| node["name"] == "alpha"),
                    "{nodes:?}"
                );
                assert!(nodes.iter().any(|node| node["name"] == "beta"), "{nodes:?}");
            }
            "cycles" => {
                assert_eq!(report["cycles"].as_array().expect("cycles").len(), 1);
            }
            _ => unreachable!("unexpected graph mode"),
        }

        let jsonl = graph(path, mode, "jsonl", args);
        assert_eq!(jsonl.lines().count(), 1, "{mode}");
        assert_eq!(
            serde_json::from_str::<Value>(&jsonl).expect("JSONL graph record"),
            report
        );
        let compact = graph(path, mode, "compact", args);
        assert!(compact.starts_with(&format!("graph: {mode}")), "{compact}");
        assert!(!compact.contains("file_hash"), "{compact}");
        assert!(!compact.contains("{\""));
        assert_eq!(compact, graph(path, mode, "compact", args));
    }
}

#[test]
fn graph_certainty_filter_excludes_candidate_cycles() {
    let repo = indexed_repo();
    let result = graph(
        repo.path(),
        "cycles",
        "json",
        &["--min-certainty", "verified_static"],
    );
    let report: Value = serde_json::from_str(&result).expect("JSON graph report");

    assert_eq!(report["cycles"], json!([]));
}

#[test]
fn graph_strict_refuses_a_stale_generation() {
    let repo = indexed_repo();
    let path = repo.path();
    fs::write(path.join("a/lib.rs"), "fn updated() {}").expect("edit indexed fixture");

    let report: Value =
        serde_json::from_str(&graph(path, "summary", "json", &[])).expect("JSON graph report");
    assert_eq!(report["freshness"], "stale");
    rhumbly(path, &["graph", "--mode", "summary", "--strict"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::contains("stale").and(predicate::str::contains("run `rhumbly index`")),
        );
}

#[test]
fn graph_mcp_text_matches_cli_json_verbatim() {
    let repo = indexed_repo();
    let requests = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "graph", "arguments": {"mode": "neighborhood", "node": "alpha"}}}),
    ];
    let input: String = requests
        .iter()
        .map(|request| format!("{request}\n"))
        .collect();
    let mut command = rhumbly(repo.path(), &["mcp"]);
    command.write_stdin(input);
    let output = stdout(command);
    let response = output
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("JSON-RPC response"))
        .find(|response| response["id"] == 2)
        .expect("graph tool response");
    assert_eq!(response["result"]["isError"], false, "{response}");
    let mcp_text = response["result"]["content"][0]["text"]
        .as_str()
        .expect("result text");
    assert_eq!(mcp_text.trim_end().lines().count(), 1);
    assert_eq!(
        mcp_text,
        graph(repo.path(), "neighborhood", "jsonl", &["--node", "alpha"])
    );
}

#[test]
fn daemon_and_ui_help_advertise_their_entry_points() {
    let repo = tempdir().expect("create workspace");
    for subcommand in ["start", "status", "stop"] {
        rhumbly(repo.path(), &["daemon", "--help"])
            .assert()
            .success()
            .stdout(predicate::str::contains(subcommand));
    }
    rhumbly(repo.path(), &["ui", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("ui [OPTIONS]"));
}

#[cfg(unix)]
#[test]
fn daemon_status_and_stop_fail_cleanly_when_the_socket_is_missing() {
    use std::os::unix::fs::PermissionsExt;

    let repo = tempdir().expect("create workspace");
    let socket = repo.path().join("missing.sock");
    let token_file = repo.path().join("token");
    fs::write(
        &token_file,
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    )
    .expect("write fixture token");
    fs::set_permissions(&token_file, fs::Permissions::from_mode(0o600))
        .expect("restrict token permissions");

    for operation in ["status", "stop"] {
        rhumbly(repo.path(), &["daemon", operation, "--socket"])
            .arg(&socket)
            .arg("--token-file")
            .arg(&token_file)
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains("connect"));
        assert!(!socket.exists());
    }
}

#[test]
fn graph_report_exposes_nodes_truncated_and_non_code_kinds() {
    let repo = tempdir().expect("create workspace");
    fs::write(
        repo.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n[dependencies]\nanyhow = \"1.0\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(
        repo.path().join("lib.rs"),
        "pub fn work() {}\n#[test]\nfn test_work() { work(); }\n",
    )
    .expect("write lib.rs");
    fs::write(
        repo.path().join("Routes.cs"),
        "class Api { [HttpGet(\"/ping\")] public void Ping() {} }\n",
    )
    .expect("write Routes.cs");
    rhumbly(repo.path(), &["index"]).assert().success();

    let raw = graph(repo.path(), "summary", "json", &[]);
    let report: Value = serde_json::from_str(&raw).expect("JSON graph report");
    assert_eq!(report["schema"], "rhumbly.graph.v1");
    assert_eq!(report["nodes_truncated"], false);
    assert_eq!(report["edges_truncated"], false);
    assert_eq!(report["truncated"], false);
    assert!(report["nodes_by_kind"]["package"].as_u64().unwrap_or(0) >= 2);
    assert!(report["nodes_by_kind"]["route"].as_u64().unwrap_or(0) >= 1);
    assert!(report["edges_by_kind"]["depends_on"].as_u64().unwrap_or(0) >= 1);
    assert!(report["edges_by_kind"]["tests"].as_u64().unwrap_or(0) >= 1);
}

#[test]
fn graph_and_query_disclose_dependency_tree_exclusions() {
    let repo = tempdir().expect("create workspace");
    let root = repo.path();
    for path in [
        "vendor/lib.rs",
        "pkg/node_modules/lib.rs",
        "internal/vendor/lib.rs",
    ] {
        let file = root.join(path);
        fs::create_dir_all(file.parent().expect("parent")).expect("create fixture directory");
        fs::write(file, "fn fixture() {}").expect("write fixture");
    }
    fs::write(root.join("pkg/package.json"), "{}").expect("write manifest");
    rhumbly(root, &["index"]).assert().success();
    for args in [
        &["graph", "--mode", "summary", "--format", "json"][..],
        &[
            "query",
            "--match",
            "MATCH (f:file) RETURN f.path",
            "--format",
            "json",
        ],
    ] {
        let mut command = rhumbly(root, args);
        command.env("RHUMBLY_GRAPH_INCLUDE_DEPENDENCIES", "0");
        let excluded = stdout(command);
        let mut command = rhumbly(root, args);
        command.env("RHUMBLY_GRAPH_INCLUDE_DEPENDENCIES", "1");
        let included = stdout(command);
        let excluded: Value = serde_json::from_str(&excluded).expect("JSON report");
        let included: Value = serde_json::from_str(&included).expect("JSON report");
        assert_eq!(
            excluded["coverage_notes"],
            json!([{
                "reason": "dependency_trees_excluded",
                "roots": ["pkg/node_modules", "vendor"],
                "setting": "RHUMBLY_GRAPH_INCLUDE_DEPENDENCIES",
                "include_dependency_trees": false
            }])
        );
        assert!(included["coverage_notes"].is_null());
    }
}

#[test]
fn health_reports_candidate_dead_code_fan_and_cycles() {
    let repo = indexed_repo();
    fs::write(
        repo.path().join("a/lib.rs"),
        "use std::fmt::Debug;\nfn alpha() { beta(); }\nfn dormant() {}\npub fn exported() {}\nfn main() {}\n#[test]\nfn test_case() {}\n",
    )
    .expect("write graph fixture");
    rhumbly(repo.path(), &["index"]).assert().success();
    let report: Value = serde_json::from_str(&graph(repo.path(), "health", "json", &[]))
        .expect("JSON health report");
    assert_eq!(report["dead_code"].as_array().expect("candidates").len(), 1);
    assert_eq!(report["dead_code"][0]["name"], "dormant");
    assert_eq!(report["unused_imports"][0]["name"], "Debug");
    assert_eq!(report["dead_code"][0]["certainty"], "candidate");
    assert_eq!(report["fan_in"][0]["count"], 1);
    assert_eq!(report["fan_out"][0]["count"], 1);
    assert_eq!(report["cycles"].as_array().expect("cycles").len(), 1);
}

#[test]
fn health_excludes_go_exports_and_entry_points() {
    let repo = tempdir().expect("create workspace");
    fs::write(
        repo.path().join("main.go"),
        "package main\nfunc main() {}\nfunc init() {}\nfunc Exported() {}\nfunc uncalled() {}\n",
    )
    .expect("write Go fixture");
    rhumbly(repo.path(), &["index"]).assert().success();
    let report: Value = serde_json::from_str(&graph(repo.path(), "health", "json", &[]))
        .expect("JSON health report");
    assert_eq!(report["dead_code"].as_array().expect("candidates").len(), 1);
    assert_eq!(report["dead_code"][0]["name"], "uncalled");
}
