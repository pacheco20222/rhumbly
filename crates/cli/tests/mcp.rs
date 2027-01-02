#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use std::{fs, path::Path};

use assert_cmd::Command;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

fn rhumbly(repo: &Path) -> Command {
    let mut process = Command::new(env!("CARGO_BIN_EXE_rhumbly"));
    process.arg("--repo").arg(repo);
    process
}

fn indexed_repo() -> TempDir {
    let repo = tempdir().expect("create workspace");
    fs::write(
        repo.path().join("lib.rs"),
        "pub fn refresh_cache() {\n    reload();\n}\n\nfn reload() {}\n",
    )
    .expect("write fixture");
    rhumbly(repo.path()).arg("index").assert().success();
    repo
}

fn session(repo: &Path, requests: &[Value]) -> Vec<Value> {
    let input: String = requests
        .iter()
        .map(|request| format!("{request}\n"))
        .collect();
    let result = rhumbly(repo)
        .arg("mcp")
        .write_stdin(input)
        .assert()
        .success();
    String::from_utf8(result.get_output().stdout.clone())
        .expect("utf-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("stdout line is a JSON-RPC message"))
        .collect()
}

fn call(id: u32, name: &str, arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
        "params": {"name": name, "arguments": arguments}})
}

fn cli_json(repo: &Path, args: &[&str]) -> String {
    let result = rhumbly(repo)
        .args(["--format", "json"])
        .args(args)
        .assert()
        .success();
    String::from_utf8(result.get_output().stdout.clone()).expect("utf-8")
}

fn cli_jsonl(repo: &Path, args: &[&str]) -> String {
    let result = rhumbly(repo)
        .args(["--format", "jsonl"])
        .args(args)
        .assert()
        .success();
    String::from_utf8(result.get_output().stdout.clone()).expect("utf-8")
}

fn response_for(responses: &[Value], id: u32) -> &Value {
    responses
        .iter()
        .find(|response| response["id"] == id)
        .expect("a response with the requested id")
}

fn text(response: &Value) -> &str {
    response["result"]["content"][0]["text"]
        .as_str()
        .expect("text content")
}

#[test]
fn mcp_session_matches_cli_json_and_reports_failures() {
    let repo = indexed_repo();
    let responses = session(
        repo.path(),
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            call(3, "symbol", json!({"query": "refresh_cache"})),
            call(4, "context", json!({"task": "fix refresh_cache"})),
            call(5, "expand", json!({"handle": "garbage"})),
            call(6, "symbol", json!({"query": "--strict"})),
            call(7, "status", json!({})),
            call(8, "impact", json!({"base": "--strict"})),
            call(9, "search", json!({"pattern": "reload", "path": "*.rs"})),
            call(10, "search", json!({"pattern": "reload", "path": "*.cs"})),
            call(11, "outline", json!({"path": "lib.rs"})),
            call(
                12,
                "symbol",
                json!({"query": "refresh_cache", "snippet": true}),
            ),
            call(
                13,
                "symbol",
                json!({"query": "refresh_cache", "source": true}),
            ),
        ],
    );

    assert_eq!(responses.len(), 13, "the notification gets no response");
    assert_eq!(
        response_for(&responses, 1)["result"]["protocolVersion"],
        "2025-06-18"
    );
    for (id, arguments) in [
        (11, &["outline", "--", "lib.rs"][..]),
        (12, &["symbol", "--snippet", "--", "refresh_cache"][..]),
        (13, &["symbol", "--source", "--", "refresh_cache"][..]),
    ] {
        let response = response_for(&responses, id);
        assert_eq!(response["result"]["isError"], false, "{response}");
        assert_eq!(text(response), cli_jsonl(repo.path(), arguments));
    }
    let tools = &response_for(&responses, 2)["result"]["tools"];
    assert!(tools.as_array().expect("tools").len() >= 11);
    for name in ["semantic", "diagnostics"] {
        let tool = tools
            .as_array()
            .expect("tools")
            .iter()
            .find(|tool| tool["name"] == name)
            .expect("language server tool");
        let schema = &tool["inputSchema"];
        let trust = &schema["properties"]["trust_lsp"];
        assert_eq!(trust["type"], "boolean");
        assert_eq!(trust["const"], true);
        assert!(
            schema["required"]
                .as_array()
                .expect("required arguments")
                .contains(&json!("trust_lsp"))
        );
    }
    for name in ["context", "expand"] {
        let tool = tools
            .as_array()
            .expect("tools")
            .iter()
            .find(|tool| tool["name"] == name)
            .expect("retrieval tool");
        assert_eq!(
            tool["inputSchema"]["properties"]["tokenizer"]["enum"],
            json!(["bytes", "rhumbly-code-v1"])
        );
    }

    let search_tool = tools
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "search")
        .expect("search tool");
    let path = &search_tool["inputSchema"]["properties"]["path"];
    assert!(
        path["description"]
            .as_str()
            .is_some_and(|description| description.contains("any search mode"))
    );
    for (id, expected) in [(9, 2), (10, 0)] {
        let search = response_for(&responses, id);
        assert_eq!(search["result"]["isError"], false, "{}", text(search));
        let report: Value = serde_json::from_str(text(search)).expect("search envelope");
        assert_eq!(
            report["results"].as_array().expect("results").len(),
            expected
        );
    }

    let impact = response_for(&responses, 8);
    assert_eq!(impact["result"]["isError"], true);
    assert!(text(impact).contains("requires a Git worktree"));

    let symbol = response_for(&responses, 3);
    assert_eq!(symbol["result"]["isError"], false);
    assert_eq!(
        text(symbol),
        cli_jsonl(repo.path(), &["symbol", "--", "refresh_cache"])
    );
    let context: Value =
        serde_json::from_str(text(response_for(&responses, 4))).expect("context envelope");
    assert_eq!(context["schema"], "rhumbly.context.v1");

    let expand = response_for(&responses, 5);
    assert_eq!(expand["result"]["isError"], true);
    assert!(text(expand).contains("error"));
    assert_eq!(
        response_for(&responses, 6)["result"]["isError"],
        false,
        "a flag-like query is data"
    );
    let status = response_for(&responses, 7);
    assert_eq!(status["result"]["isError"], false);
    assert_eq!(text(status), cli_jsonl(repo.path(), &["status"]));
}

#[test]
fn status_coverage_matches_cli_json() {
    let repo = indexed_repo();
    let responses = session(
        repo.path(),
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"}),
            call(2, "status", json!({"coverage": true})),
            call(3, "status", json!({"coverage": false})),
        ],
    );
    let tools = response_for(&responses, 4)["result"]["tools"]
        .as_array()
        .expect("tool schemas");
    let status_tool = tools
        .iter()
        .find(|tool| tool["name"] == "status")
        .expect("status tool");
    assert_eq!(
        status_tool["inputSchema"]["properties"]["coverage"]["type"],
        "boolean"
    );
    assert_eq!(status_tool["annotations"]["readOnlyHint"], true);
    let status = response_for(&responses, 2);
    assert_eq!(status["result"]["isError"], false);
    assert_eq!(
        text(status),
        cli_jsonl(repo.path(), &["status", "--coverage"])
    );
    assert_eq!(
        text(response_for(&responses, 3)),
        cli_jsonl(repo.path(), &["status"])
    );
}

#[test]
fn mcp_architecture_matches_cli_and_is_advertised() {
    let repo = indexed_repo();
    let responses = session(
        repo.path(),
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            call(
                2,
                "architecture",
                json!({"level": "module", "limit": 1, "strict": true, "timeout": 5_000}),
            ),
        ],
    );

    let tools = response_for(&responses, 1)["result"]["tools"]
        .as_array()
        .expect("tools");
    assert!(tools.iter().any(|tool| tool["name"] == "architecture"));
    let architecture = response_for(&responses, 2);
    assert_eq!(architecture["result"]["isError"], false);
    assert_eq!(
        text(architecture),
        cli_jsonl(
            repo.path(),
            &[
                "architecture",
                "--level",
                "module",
                "--limit",
                "1",
                "--strict",
                "--timeout",
                "5000"
            ]
        )
    );
}

#[test]
fn mcp_implementations_matches_cli_json() {
    let repo = tempdir().expect("create workspace");
    fs::write(
        repo.path().join("lib.rs"),
        "trait Handler {}\nstruct Worker;\nimpl Handler for Worker {}\n",
    )
    .expect("write fixture");
    rhumbly(repo.path()).arg("index").assert().success();

    let responses = session(
        repo.path(),
        &[call(
            1,
            "implementations",
            json!({"query": "Handler", "depth": 1}),
        )],
    );

    let response = response_for(&responses, 1);
    assert_eq!(response["result"]["isError"], false);
    assert_eq!(
        text(response),
        cli_jsonl(
            repo.path(),
            &["implementations", "--depth", "1", "--", "Handler"]
        )
    );
    let report: Value = serde_json::from_str(text(response)).expect("implementation envelope");
    let results = report["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["name"], "Worker");
}

#[test]
fn named_tokenizer_context_and_expand_match_cli_json() {
    let repo = indexed_repo();
    let tokenizer = "rhumbly-code-v1";
    let task = "refresh_cache";
    let packed = cli_jsonl(repo.path(), &["context", task, "--tokenizer", tokenizer]);
    let report: Value = serde_json::from_str(&packed).expect("context envelope");
    let handle = report["items"][0]["handle"].as_str().expect("handle");
    let expanded = cli_jsonl(repo.path(), &["expand", handle, "--tokenizer", tokenizer]);

    let responses = session(
        repo.path(),
        &[
            call(1, "context", json!({"task": task, "tokenizer": tokenizer})),
            call(
                2,
                "expand",
                json!({"handle": handle, "tokenizer": tokenizer}),
            ),
            call(
                3,
                "context",
                json!({"task": task, "tokenizer": "unrecognized"}),
            ),
            call(
                4,
                "expand",
                json!({"handle": handle, "tokenizer": "unrecognized"}),
            ),
        ],
    );
    for (id, expected) in [(1, packed), (2, expanded)] {
        let response = response_for(&responses, id);
        assert_eq!(response["result"]["isError"], false);
        assert_eq!(text(response), expected);
    }
    for id in [3, 4] {
        let response = response_for(&responses, id);
        assert_eq!(response["result"]["isError"], true);
        assert!(text(response).contains("unrecognized"));
    }
}

#[test]
fn mcp_deps_matches_cli_json_for_the_same_query() {
    let repo = indexed_repo();
    fs::write(
        repo.path().join("package.json"),
        r#"{"name":"frontend","dependencies":{"shared":"^2.0.0"}}"#,
    )
    .expect("write manifest");
    rhumbly(repo.path()).arg("index").assert().success();

    let responses = session(
        repo.path(),
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            call(3, "deps", json!({"query": "shared"})),
        ],
    );

    assert!(
        response_for(&responses, 2)["result"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .any(|tool| tool["name"] == "deps")
    );
    let mcp: Value = serde_json::from_str(text(response_for(&responses, 3))).expect("MCP report");
    let cli: Value =
        serde_json::from_str(&cli_json(repo.path(), &["deps", "shared"])).expect("CLI report");
    assert_eq!(mcp, cli);
}

#[path = "mcp/freshness.rs"]
mod freshness;

fn compact_session(repo: &Path, requests: &[Value]) -> Vec<Value> {
    let input: String = requests
        .iter()
        .map(|request| format!("{request}\n"))
        .collect();
    let result = rhumbly(repo)
        .args(["--format", "compact", "mcp"])
        .write_stdin(input)
        .assert()
        .success();
    String::from_utf8(result.get_output().stdout.clone())
        .expect("utf-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect()
}

fn cli_compact(repo: &Path, args: &[&str]) -> (String, String) {
    let result = rhumbly(repo).args(args).assert().success();
    let output = result.get_output();
    let utf8 = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).expect("utf-8");
    (utf8(&output.stdout), utf8(&output.stderr))
}

#[test]
fn an_explicit_compact_format_returns_the_cli_compact_text_within_its_budget() {
    let repo = indexed_repo();
    let responses = compact_session(
        repo.path(),
        &[
            call(1, "callers", json!({"query": "reload"})),
            call(2, "symbol", json!({"query": "reload", "budget": 150})),
        ],
    );
    for (id, args) in [
        (1, &["callers", "reload"][..]),
        (2, &["symbol", "reload", "--budget", "150"][..]),
    ] {
        let (stdout, _) = cli_compact(repo.path(), args);
        assert_eq!(text(response_for(&responses, id)), stdout);
    }
    let json = session(
        repo.path(),
        &[call(1, "callers", json!({"query": "reload"}))],
    );
    assert!(serde_json::from_str::<Value>(text(response_for(&json, 1))).is_ok());
    assert!(text(response_for(&responses, 1)).len() < text(response_for(&json, 1)).len());
}

#[test]
fn compact_results_carry_the_warnings_the_cli_prints_to_stderr() {
    let repo = indexed_repo();
    let oversized = format!("pub fn huge() {{}}\n//{}\n", "x".repeat(1_100_000));
    fs::write(repo.path().join("huge.rs"), oversized).expect("write oversized file");
    rhumbly(repo.path()).arg("index").assert().success();
    let request = call(1, "symbol", json!({"query": "reload"}));
    let (stdout, stderr) = cli_compact(repo.path(), &["symbol", "reload"]);
    assert!(stderr.contains("warning: missing extractions"), "{stderr}");
    let compact = compact_session(repo.path(), std::slice::from_ref(&request));
    assert_eq!(text(response_for(&compact, 1)), format!("{stderr}{stdout}"));
    let json = session(repo.path(), &[request]);
    assert!(serde_json::from_str::<Value>(text(response_for(&json, 1))).is_ok());
}
