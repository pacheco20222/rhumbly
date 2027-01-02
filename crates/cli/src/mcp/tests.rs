#![allow(clippy::expect_used, clippy::panic)]

use super::{CappedBuffer, Options, guarded, protocol::MAX_LINE_BYTES, serve, tools};
use serde_json::{Value, json};
use std::{
    io::{Cursor, Write},
    path::Path,
};

fn exchange(input: &[u8]) -> Vec<Value> {
    exchange_in(Path::new("."), input)
}

fn exchange_in(repo: &Path, input: &[u8]) -> Vec<Value> {
    let mut output = Vec::new();
    serve(
        repo,
        Options::default(),
        &mut Cursor::new(input),
        &mut output,
    )
    .expect("serve");
    String::from_utf8(output)
        .expect("utf-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect()
}

fn one(request: &str) -> Value {
    let mut responses = exchange(format!("{request}\n").as_bytes());
    assert_eq!(responses.len(), 1);
    responses.remove(0)
}

fn argv(tool: &str, arguments: &Value) -> Result<Vec<String>, i64> {
    let arguments = arguments.as_object().expect("object");
    tools::find(tool)
        .expect("tool")
        .argv(Path::new("/repo"), arguments)
        .map(|argv| {
            argv.into_iter()
                .map(|part| part.to_string_lossy().into_owned())
                .collect()
        })
        .map_err(|error| error.code)
}

#[test]
fn initialize_negotiates_the_protocol_version() {
    let known = one(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
    );
    assert_eq!(known["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(known["result"]["serverInfo"]["name"], "rhumbly");
    let unknown = one(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
    );
    assert_eq!(unknown["result"]["protocolVersion"], "2025-06-18");
}

#[test]
fn notifications_get_no_response_and_ping_gets_an_empty_result() {
    let responses = exchange(
        b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n",
    );
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0]["id"], 7);
    assert_eq!(responses[0]["result"], json!({}));
}

#[test]
fn malformed_requests_get_json_rpc_errors() {
    let code = |request: &str| one(request)["error"]["code"].clone();
    assert_eq!(code(r#"{"jsonrpc":"2.0","id":1,"method":"nope"}"#), -32601);
    assert_eq!(code("{not json"), -32700);
    assert_eq!(code(r#"{"id":1,"method":"ping"}"#), -32600);
    assert_eq!(code(r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#), -32600);
    assert_eq!(
        code(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#),
        -32600
    );
}

#[test]
fn oversized_line_is_rejected_and_the_next_line_is_served() {
    let mut input = vec![b'x'; MAX_LINE_BYTES + 1];
    input.extend_from_slice(b"\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n");
    let responses = exchange(&input);
    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0]["error"]["code"], -32700);
    assert_eq!(responses[0]["id"], Value::Null);
    assert_eq!(responses[1]["id"], 2);
}

#[test]
fn tools_list_has_all_tools_in_stable_order() {
    let response = one(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
    let names: Vec<&str> = response["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("name"))
        .collect();
    assert_eq!(
        names,
        [
            "search",
            "app",
            "symbol",
            "outline",
            "ast",
            "refs",
            "callers",
            "callees",
            "implementations",
            "path",
            "query",
            "architecture",
            "impact",
            "diff",
            "tests",
            "context",
            "expand",
            "status",
            "status_git",
            "traces_ingest",
            "traces_list",
            "workspace",
            "targets",
            "deps",
            "index",
            "knowledge",
            "graph",
            "semantic",
            "diagnostics",
        ]
    );
    let app = &response["result"]["tools"][1]["inputSchema"];
    assert_eq!(app["required"], json!([]));
    let symbol = &response["result"]["tools"][2]["inputSchema"];
    assert_eq!(symbol["required"], json!(["query"]));
    assert!(
        symbol["properties"]["kinds"]["items"]["enum"]
            .as_array()
            .expect("kinds enum")
            .contains(&json!("function"))
    );
    assert_eq!(
        symbol["properties"]["lang"]["enum"],
        json!([
            "rust",
            "csharp",
            "php",
            "typescript",
            "javascript",
            "python",
            "go"
        ])
    );
}

#[test]
fn hostile_positionals_stay_data() {
    for query in ["--strict", "-h", "--repo=/etc"] {
        let parts = argv("symbol", &json!({"query": query})).expect("argv");
        assert_eq!(&parts[parts.len() - 2..], ["--", query]);
    }
}

#[test]
fn flags_use_equals_form_and_kinds_repeat() {
    let parts = argv(
        "symbol",
        &json!({"query": "a", "kinds": ["function", "struct"], "strict": true, "ignore_case": false, "limit": 5, "lang": "rust"}),
    )
    .expect("argv");
    assert_eq!(
        parts,
        [
            "rhumbly",
            "--format",
            "json",
            "--repo=/repo",
            "symbol",
            "--kind=function",
            "--kind=struct",
            "--lang=rust",
            "--limit=5",
            "--strict",
            "--",
            "a"
        ]
    );
}

#[test]
fn invalid_arguments_are_invalid_params() {
    assert_eq!(
        argv("symbol", &json!({"query": "a", "path": "/"})),
        Err(-32602)
    );
    assert_eq!(argv("symbol", &json!({})), Err(-32602));
    assert_eq!(argv("symbol", &json!({"query": 5})), Err(-32602));
    assert_eq!(
        argv("symbol", &json!({"query": "a", "limit": "5"})),
        Err(-32602)
    );
    assert_eq!(
        argv("symbol", &json!({"query": "a", "limit": -1})),
        Err(-32602)
    );
    assert_eq!(
        argv("symbol", &json!({"query": "a", "strict": "yes"})),
        Err(-32602)
    );
    assert_eq!(
        argv("symbol", &json!({"query": "a", "kinds": "function"})),
        Err(-32602)
    );
    assert_eq!(argv("status", &json!({"repo": "/"})), Err(-32602));
    let unknown = one(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"eval","arguments":{}}}"#,
    );
    assert_eq!(unknown["error"]["code"], -32602);
    let not_object = one(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"status","arguments":[]}}"#,
    );
    assert_eq!(not_object["error"]["code"], -32602);
}

#[test]
fn id_less_messages_never_run_a_tool() {
    let repo = tempfile::tempdir().expect("tempdir");
    let call =
        r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"index","arguments":{}}}"#;
    assert!(exchange_in(repo.path(), format!("{call}\n").as_bytes()).is_empty());
    assert!(!repo.path().join(".rhumbly").exists(), "index must not run");

    let with_id = call.replace("\"method\"", "\"id\":1,\"method\"");
    let responses = exchange_in(repo.path(), format!("{with_id}\n").as_bytes());
    assert_eq!(responses[0]["result"]["isError"], false);
    assert!(
        repo.path().join(".rhumbly").exists(),
        "control: index runs with an id"
    );
}

#[test]
fn string_ids_are_echoed_exactly() {
    let response = one(r#"{"jsonrpc":"2.0","id":"req-7","method":"ping"}"#);
    assert_eq!(response["id"], "req-7");
}

#[test]
fn invalid_request_echoes_a_valid_id() {
    let bad_version = one(r#"{"jsonrpc":"1.0","id":"abc","method":"ping"}"#);
    assert_eq!(bad_version["error"]["code"], -32600);
    assert_eq!(bad_version["id"], "abc");
    let bad_method = one(r#"{"jsonrpc":"2.0","id":9,"method":5}"#);
    assert_eq!(bad_method["error"]["code"], -32600);
    assert_eq!(bad_method["id"], 9);
    let bad_id = one(r#"{"jsonrpc":"2.0","id":[1],"method":"ping"}"#);
    assert_eq!(bad_id["id"], Value::Null);
}

#[test]
fn tools_call_without_params_or_name_is_invalid_params() {
    for request in [
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"arguments":{}}}"#,
    ] {
        assert_eq!(one(request)["error"]["code"], -32602);
    }
}

#[test]
fn clap_errors_carry_no_ansi_escapes() {
    let response = one(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"symbol","arguments":{"query":"a","lang":"cobol"}}}"#,
    );
    assert_eq!(response["result"]["isError"], true);
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .expect("text");
    assert!(text.contains("cobol"));
    assert!(!text.contains('\u{1b}'));
}

#[test]
fn a_panicking_command_becomes_an_error_result() {
    let result = guarded(|| panic!("boom"));
    assert_eq!(result, Err("error: internal error".to_owned()));
}

#[test]
fn capped_buffer_rejects_output_past_the_cap() {
    let mut buffer = CappedBuffer::new(4);
    buffer.write_all(b"abcd").expect("within the cap");
    assert!(buffer.write_all(b"e").is_err());
    assert_eq!(buffer.bytes, b"abcd");
}

#[test]
fn schemas_bound_integers_and_annotate_tools() {
    let tools = tools::list();
    let tools = tools.as_array().expect("tools");
    let find = |name: &str| {
        tools
            .iter()
            .find(|tool| tool["name"] == name)
            .expect("tool")
    };
    let search = &find("search")["inputSchema"]["properties"];
    assert_eq!(search["limit"]["maximum"], 10_000);
    assert_eq!(search["budget"]["maximum"], 1_048_576);
    assert_eq!(search["timeout"]["maximum"], 300);
    let architecture_timeout = &find("architecture")["inputSchema"]["properties"]["timeout"];
    assert_eq!(architecture_timeout["type"], "integer");
    assert_eq!(architecture_timeout["minimum"], 1);
    assert_eq!(architecture_timeout["maximum"], 300_000);
    let graph = &find("graph")["inputSchema"]["properties"];
    assert_eq!(
        graph["mode"]["enum"],
        json!([
            "summary",
            "schema",
            "aggregate",
            "neighborhood",
            "cycles",
            "health"
        ])
    );
    assert_eq!(
        graph["direction"]["enum"],
        json!(["outbound", "inbound", "both"])
    );
    assert_eq!(graph["limit"]["maximum"], crate::graph::MAX_RESULTS);
    assert_eq!(graph["depth"]["maximum"], crate::graph::MAX_DEPTH);
    assert_eq!(graph["timeout"]["maximum"], crate::MAX_TIMEOUT_SECS);
    let context = &find("context")["inputSchema"]["properties"];
    assert_eq!(context["limit"]["maximum"], 500);
    for tool in tools {
        let expected = if tool["name"] == "index" {
            json!({
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true
            })
        } else if matches!(
            tool["name"].as_str(),
            Some("semantic" | "diagnostics" | "traces_ingest")
        ) {
            json!({"readOnlyHint": false})
        } else {
            json!({"readOnlyHint": true})
        };
        assert_eq!(tool["annotations"], expected, "{}", tool["name"]);
    }
}

#[test]
fn index_scip_stays_inside_the_repository() {
    let outside = tempfile::tempdir().expect("outside");
    std::fs::write(outside.path().join("index.scip"), b"").expect("outside file");
    let repo = tempfile::tempdir().expect("repo");
    std::fs::write(repo.path().join("index.scip"), b"").expect("repo file");
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), repo.path().join("escape")).expect("symlink");
    let scip_argv = |scip: &str| {
        let arguments = json!({ "scip": scip });
        tools::find("index")
            .expect("tool")
            .argv(repo.path(), arguments.as_object().expect("object"))
            .map_err(|error| error.code)
    };
    let inside = scip_argv("index.scip").expect("inside file");
    let expected = format!(
        "--scip={}",
        repo.path()
            .canonicalize()
            .expect("canonical")
            .join("index.scip")
            .display()
    );
    assert!(inside.iter().any(|part| part.to_string_lossy() == expected));
    let absolute = outside.path().join("index.scip");
    for hostile in [
        absolute.to_str().expect("utf-8"),
        "../index.scip",
        "missing.scip",
        "",
        "escape/index.scip",
    ] {
        assert_eq!(scip_argv(hostile), Err(-32602), "{hostile}");
    }
}

mod traces;

#[test]
fn the_tool_list_is_short_and_keeps_units_and_trust_warnings() {
    let response = one(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
    assert!(
        response.to_string().len() < 26_000,
        "{}",
        response.to_string().len()
    );
    let tools = response["result"]["tools"].as_array().expect("tools");
    let described = |tool: &str, argument: &str| {
        tools
            .iter()
            .find(|entry| entry["name"] == tool)
            .and_then(|entry| entry["inputSchema"]["properties"][argument]["description"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    assert!(described("implementations", "timeout").contains("ms"));
    assert!(described("search", "timeout").contains("econds"));
    assert!(described("semantic", "trust_lsp").contains("local project access"));
    assert!(described("index", "semantic").contains("--trust-semantic-index"));
}
