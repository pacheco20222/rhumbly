#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

mod support;
use support::runtime_dir;

use rhumbly_adapters::lsp_live::{
    LspLimits,
    transport::{read_frame, write_frame},
};
use rhumbly_daemon::{
    DaemonClient, DaemonConfig, DaemonServer, DiagnosticsParams, ErrorCode, LspPool,
    LspRequestConfig, ResponsePayload, SemanticParams, WireDiagnosticSeverity,
    WireHierarchyDirection, WireSemanticOperation,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};
use tempfile::{TempDir, tempdir};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) == Some("--rhumbly-mock-lsp") {
        let mode = args.get(2).map(String::as_str).unwrap_or("normal");
        let log_dir = args.get(3).map(PathBuf::from);
        serve_mock_lsp(mode, log_dir.as_deref());
        return ExitCode::SUCCESS;
    }

    if args.get(1).is_some_and(|arg| arg == "warm_readiness") {
        retains_readiness_in_warm_pool();
        return ExitCode::SUCCESS;
    }
    retains_readiness_in_warm_pool();
    rejects_when_trust_lsp_is_false();
    rejects_server_override_when_disallowed();
    warm_reuse_across_requests_and_edits();
    closes_stale_opened_doc_before_querying_other_file();
    limit_truncation_sets_truncated_flag();
    recovers_after_server_crash();
    evicts_lru_beyond_seven_sessions();
    shutdown_reaps_warm_lsp_children();
    ide_ops_and_workspace_diagnostics();
    external_targets_enforced_and_warm_reused();
    eprintln!("daemon lsp_pool tests passed");
    ExitCode::SUCCESS
}

fn self_exe() -> String {
    env::current_exe()
        .expect("current_exe")
        .into_os_string()
        .into_string()
        .expect("utf8 exe")
}

fn make_repo() -> TempDir {
    let dir = tempdir().expect("tempdir");
    fs::write(
        dir.path().join("lib.rs"),
        "pub fn alpha() -> i32 { 1 }\npub fn beta() -> i32 { alpha() }\n",
    )
    .expect("write lib.rs");
    dir
}

fn start_daemon_with(
    repo: &Path,
    runtime: &Path,
    trust_lsp: bool,
    allow_override: bool,
    allow_external: bool,
) -> rhumbly_daemon::DaemonHandle {
    let mut cfg = DaemonConfig::new(repo, runtime.join("run/rhumbly.sock"));
    cfg.request_timeout = Duration::from_secs(10);
    cfg.idle_timeout = Duration::from_secs(30);
    cfg.trust_lsp = trust_lsp;
    cfg.allow_lsp_server_override = allow_override;
    cfg.allow_external_targets = allow_external;
    DaemonServer::start(cfg).expect("start daemon")
}

fn start_daemon(
    repo: &Path,
    runtime: &Path,
    trust_lsp: bool,
    allow_override: bool,
) -> rhumbly_daemon::DaemonHandle {
    start_daemon_with(repo, runtime, trust_lsp, allow_override, false)
}

fn semantic_req(
    path: &str,
    operation: WireSemanticOperation,
    byte_offset: Option<usize>,
    mode: &str,
    log_dir: Option<&Path>,
) -> SemanticParams {
    let mut server_args = vec!["--rhumbly-mock-lsp".to_owned(), mode.to_owned()];
    if let Some(dir) = log_dir {
        server_args.push(dir.display().to_string());
    }
    SemanticParams {
        path: Some(path.to_owned()),
        language: None,
        operation,
        byte_offset,
        new_name: None,
        end_byte_offset: None,
        include_declaration: false,
        direction: None,
        query: None,
        allow_external_targets: false,
        server: Some(self_exe()),
        server_args,
        limit: Some(50),
        timeout_ms: Some(5000),
    }
}

fn rejects_when_trust_lsp_is_false() {
    let repo = make_repo();
    let runtime = runtime_dir().expect("runtime");
    let log = tempdir().expect("log");
    let handle = start_daemon(repo.path(), runtime.path(), false, true);
    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    let sem = client
        .semantic(semantic_req(
            "lib.rs",
            WireSemanticOperation::Hover,
            Some(4),
            "normal",
            Some(log.path()),
        ))
        .expect("semantic response");
    assert!(!sem.ok);
    assert_eq!(sem.error.expect("err").code, ErrorCode::Unauthorized);

    let diag = client
        .diagnostics(DiagnosticsParams {
            path: Some("lib.rs".to_owned()),
            language: None,
            workspace: false,
            allow_external_targets: false,
            severity: None,
            server: Some(self_exe()),
            server_args: vec!["--rhumbly-mock-lsp".to_owned(), "normal".to_owned()],
            limit: Some(50),
            timeout_ms: Some(5000),
        })
        .expect("diag response");
    assert!(!diag.ok);
    assert_eq!(diag.error.expect("err").code, ErrorCode::Unauthorized);
    assert!(!log.path().join("init.count").exists());
    drop(client);
    handle.shutdown().expect("shutdown");
}

fn rejects_server_override_when_disallowed() {
    let repo = make_repo();
    let runtime = runtime_dir().expect("runtime");
    let log = tempdir().expect("log");
    let handle = start_daemon(repo.path(), runtime.path(), true, false);
    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    let sem = client
        .semantic(semantic_req(
            "lib.rs",
            WireSemanticOperation::Hover,
            Some(4),
            "normal",
            Some(log.path()),
        ))
        .expect("semantic response");
    assert!(!sem.ok);
    assert_eq!(sem.error.expect("err").code, ErrorCode::Unauthorized);
    assert!(!log.path().join("init.count").exists());
    drop(client);
    handle.shutdown().expect("shutdown");
}

fn retains_readiness_in_warm_pool() {
    let repo = make_repo();
    let root = repo.path().canonicalize().expect("canonical root");
    let pool = LspPool::new();
    let config = LspRequestConfig {
        repo_root: &root,
        request_timeout: Duration::from_secs(1),
        trust_lsp: true,
        allow_lsp_server_override: true,
        allow_external_targets: false,
    };
    let request = semantic_req(
        "lib.rs",
        WireSemanticOperation::Hover,
        Some(4),
        "warm_readiness",
        None,
    );
    let mut pid = None;
    for _ in 0..2 {
        let reply = pool.execute_semantic(&config, &request).expect("hover");
        assert!(
            matches!(reply, ResponsePayload::Semantic { result } if result["hover"].is_object())
        );
        let current = pool.session_pid_for_language("rust").expect("live server");
        assert_eq!(*pid.get_or_insert(current), current);
    }
}

fn warm_reuse_across_requests_and_edits() {
    let repo = make_repo();
    let runtime = runtime_dir().expect("runtime");
    let log = tempdir().expect("log");
    let handle = start_daemon(repo.path(), runtime.path(), true, true);
    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    let r1 = client
        .semantic(semantic_req(
            "lib.rs",
            WireSemanticOperation::Hover,
            Some(4),
            "normal",
            Some(log.path()),
        ))
        .expect("hover")
        .into_result()
        .expect("ok hover");
    assert!(matches!(r1, ResponsePayload::Semantic { .. }));
    assert_eq!(handle.lsp_pool().session_count(), 1);
    let pid1 = handle
        .lsp_pool()
        .session_pid_for_language("rust")
        .expect("pid1");

    let r2 = client
        .semantic(semantic_req(
            "lib.rs",
            WireSemanticOperation::Definition,
            Some(4),
            "normal",
            Some(log.path()),
        ))
        .expect("def")
        .into_result()
        .expect("ok def");
    assert!(matches!(r2, ResponsePayload::Semantic { .. }));
    let pid2 = handle
        .lsp_pool()
        .session_pid_for_language("rust")
        .expect("pid2");
    assert_eq!(pid1, pid2, "second request must reuse same LSP child PID");

    let diag = client
        .diagnostics(DiagnosticsParams {
            path: Some("lib.rs".to_owned()),
            language: None,
            workspace: false,
            allow_external_targets: false,
            severity: Some(WireDiagnosticSeverity::Warning),
            server: Some(self_exe()),
            server_args: vec![
                "--rhumbly-mock-lsp".to_owned(),
                "normal".to_owned(),
                log.path().display().to_string(),
            ],
            limit: Some(1),
            timeout_ms: Some(5000),
        })
        .expect("diag")
        .into_result()
        .expect("ok diag");
    let result = match diag {
        ResponsePayload::Diagnostics { result } => Some(result),
        _ => None,
    }
    .expect("expected diagnostics payload");
    assert_eq!(result["diagnostics"].as_array().expect("arr").len(), 1);
    assert_eq!(result["diagnostics"][0]["severity"], "warning");

    // Edit file on disk -> triggers didChange on the same warm session.
    fs::write(
        repo.path().join("lib.rs"),
        "pub fn alpha() -> i32 { 2 }\npub fn beta() -> i32 { alpha() }\n",
    )
    .expect("edit lib.rs");
    let r3 = client
        .semantic(semantic_req(
            "lib.rs",
            WireSemanticOperation::Symbols,
            None,
            "normal",
            Some(log.path()),
        ))
        .expect("symbols")
        .into_result()
        .expect("ok symbols");
    assert!(matches!(r3, ResponsePayload::Semantic { .. }));
    assert_eq!(
        handle.lsp_pool().session_pid_for_language("rust"),
        Some(pid1)
    );

    assert_eq!(read_counter(&log.path().join("init.count")), 1);
    assert_eq!(read_counter(&log.path().join("open.count")), 1);
    assert_eq!(read_counter(&log.path().join("change.count")), 1);

    drop(client);
    handle.shutdown().expect("shutdown");
    assert_eq!(read_counter(&log.path().join("shutdown.count")), 1);
}

fn closes_stale_opened_doc_before_querying_other_file() {
    let repo = make_repo();
    fs::write(repo.path().join("a.rs"), "pub fn alpha() -> i32 { 1 }\n").expect("write a.rs");
    fs::write(repo.path().join("b.rs"), "pub fn beta() -> i32 { 2 }\n").expect("write b.rs");
    let runtime = runtime_dir().expect("runtime");
    let log = tempdir().expect("log");
    let handle = start_daemon(repo.path(), runtime.path(), true, true);
    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    let r1 = client
        .semantic(semantic_req(
            "a.rs",
            WireSemanticOperation::Hover,
            Some(7),
            "normal",
            Some(log.path()),
        ))
        .expect("hover a")
        .into_result()
        .expect("ok hover a");
    assert!(matches!(r1, ResponsePayload::Semantic { .. }));

    // Mutate file A on disk so its warm VFS buffer becomes stale before querying file B.
    fs::write(repo.path().join("a.rs"), "pub fn alpha() -> i32 { 99 }\n").expect("modify a.rs");

    let r2 = client
        .semantic(semantic_req(
            "b.rs",
            WireSemanticOperation::Hover,
            Some(7),
            "normal",
            Some(log.path()),
        ))
        .expect("hover b")
        .into_result()
        .expect("ok hover b");
    assert!(matches!(r2, ResponsePayload::Semantic { .. }));

    assert_eq!(read_counter(&log.path().join("init.count")), 1);
    assert_eq!(read_counter(&log.path().join("close.count")), 1);

    let events: Vec<String> = fs::read_to_string(log.path().join("events.log"))
        .expect("events.log")
        .lines()
        .map(str::to_owned)
        .collect();
    let close_a_idx = events
        .iter()
        .position(|line| line.starts_with("textDocument/didClose ") && line.ends_with("/a.rs"))
        .expect("didClose for a.rs");
    let open_b_idx = events
        .iter()
        .position(|line| line.starts_with("textDocument/didOpen ") && line.ends_with("/b.rs"))
        .expect("didOpen for b.rs");
    let hover_b_idx = events
        .iter()
        .position(|line| line.starts_with("textDocument/hover ") && line.ends_with("/b.rs"))
        .expect("hover for b.rs");
    assert!(
        close_a_idx < open_b_idx && open_b_idx < hover_b_idx,
        "expected didClose(a.rs) before b.rs open/request, got {events:?}"
    );

    drop(client);
    handle.shutdown().expect("shutdown");
}

fn limit_truncation_sets_truncated_flag() {
    let repo = make_repo();
    let runtime = runtime_dir().expect("runtime");
    let log = tempdir().expect("log");
    let handle = start_daemon(repo.path(), runtime.path(), true, true);
    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    let diag_truncated = client
        .diagnostics(DiagnosticsParams {
            path: Some("lib.rs".to_owned()),
            language: None,
            workspace: false,
            allow_external_targets: false,
            severity: None,
            server: Some(self_exe()),
            server_args: vec![
                "--rhumbly-mock-lsp".to_owned(),
                "normal".to_owned(),
                log.path().display().to_string(),
            ],
            limit: Some(1),
            timeout_ms: Some(5000),
        })
        .expect("diag")
        .into_result()
        .expect("ok diag");
    let diag_val = match diag_truncated {
        ResponsePayload::Diagnostics { result } => Some(result),
        _ => None,
    }
    .expect("expected diagnostics payload");
    assert_eq!(diag_val["diagnostics"].as_array().expect("arr").len(), 1);
    assert_eq!(diag_val["truncated"], true);

    let diag_exact = client
        .diagnostics(DiagnosticsParams {
            path: Some("lib.rs".to_owned()),
            language: None,
            workspace: false,
            allow_external_targets: false,
            severity: Some(WireDiagnosticSeverity::Warning),
            server: Some(self_exe()),
            server_args: vec![
                "--rhumbly-mock-lsp".to_owned(),
                "normal".to_owned(),
                log.path().display().to_string(),
            ],
            limit: Some(1),
            timeout_ms: Some(5000),
        })
        .expect("diag exact")
        .into_result()
        .expect("ok diag exact");
    let diag_exact_val = match diag_exact {
        ResponsePayload::Diagnostics { result } => Some(result),
        _ => None,
    }
    .expect("expected diagnostics payload");
    assert_eq!(
        diag_exact_val["diagnostics"].as_array().expect("arr").len(),
        1
    );
    assert_eq!(diag_exact_val["truncated"], false);

    let mut refs_req = semantic_req(
        "lib.rs",
        WireSemanticOperation::References,
        Some(7),
        "normal",
        Some(log.path()),
    );
    refs_req.limit = Some(1);
    let refs_payload = client
        .semantic(refs_req)
        .expect("refs")
        .into_result()
        .expect("ok refs");
    let refs_val = match refs_payload {
        ResponsePayload::Semantic { result } => Some(result),
        _ => None,
    }
    .expect("expected semantic payload");
    assert_eq!(refs_val["locations"].as_array().expect("arr").len(), 1);
    assert_eq!(refs_val["truncated"], true);

    let mut sym_req = semantic_req(
        "lib.rs",
        WireSemanticOperation::Symbols,
        None,
        "normal",
        Some(log.path()),
    );
    sym_req.limit = Some(1);
    let sym_payload = client
        .semantic(sym_req)
        .expect("syms")
        .into_result()
        .expect("ok syms");
    let sym_val = match sym_payload {
        ResponsePayload::Semantic { result } => Some(result),
        _ => None,
    }
    .expect("expected semantic payload");
    let symbols = sym_val["symbols"].as_array().expect("arr");
    assert_eq!(symbols.len(), 1);
    assert_eq!(
        symbols[0]["children"].as_array().expect("children").len(),
        0
    );
    assert_eq!(sym_val["truncated"], true);

    drop(client);
    handle.shutdown().expect("shutdown");
}

fn recovers_after_server_crash() {
    let repo = make_repo();
    let runtime = runtime_dir().expect("runtime");
    let log = tempdir().expect("log");
    let handle = start_daemon(repo.path(), runtime.path(), true, true);
    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    // crash_once: first hover succeeds, second request (definition) crashes server,
    // third request (next spawn) sees init.count == 2 and succeeds cleanly.
    let ok1 = client
        .semantic(semantic_req(
            "lib.rs",
            WireSemanticOperation::Hover,
            Some(4),
            "crash_once",
            Some(log.path()),
        ))
        .expect("first hover");
    assert!(ok1.ok);
    let pid1 = handle
        .lsp_pool()
        .session_pid_for_language("rust")
        .expect("pid1");

    let crashed = client
        .semantic(semantic_req(
            "lib.rs",
            WireSemanticOperation::Definition,
            Some(4),
            "crash_once",
            Some(log.path()),
        ))
        .expect("crashed response");
    assert!(matches!(
        crashed.into_result().expect("structured crash outcome"),
        ResponsePayload::Semantic { result } if result["reason"] == "server_crashed"
    ));
    assert_eq!(handle.lsp_pool().session_count(), 0);

    let recovered = client
        .semantic(semantic_req(
            "lib.rs",
            WireSemanticOperation::Definition,
            Some(4),
            "crash_once",
            Some(log.path()),
        ))
        .expect("recovered response");
    assert!(recovered.ok, "expected respawn after crash: {recovered:?}");
    let pid2 = handle
        .lsp_pool()
        .session_pid_for_language("rust")
        .expect("pid2");
    assert_ne!(pid1, pid2);
    assert_eq!(read_counter(&log.path().join("init.count")), 2);

    drop(client);
    handle.shutdown().expect("shutdown");
}

fn evicts_lru_beyond_seven_sessions() {
    let repo = make_repo();
    let runtime = runtime_dir().expect("runtime");
    let log = tempdir().expect("log");
    let handle = start_daemon(repo.path(), runtime.path(), true, true);
    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    for slot in 0..8 {
        let mut params = semantic_req(
            "lib.rs",
            WireSemanticOperation::Hover,
            Some(4),
            "normal",
            Some(log.path()),
        );
        params.server_args.push(format!("slot-{slot}"));
        let resp = client.semantic(params).expect("slot hover");
        assert!(resp.ok, "slot {slot} failed: {resp:?}");
    }
    assert_eq!(handle.lsp_pool().session_count(), 7);
    assert_eq!(read_counter(&log.path().join("init.count")), 8);
    assert_eq!(read_counter(&log.path().join("shutdown.count")), 1);

    drop(client);
    handle.shutdown().expect("shutdown");
    assert_eq!(read_counter(&log.path().join("shutdown.count")), 8);
}

fn shutdown_reaps_warm_lsp_children() {
    let repo = make_repo();
    let runtime = runtime_dir().expect("runtime");
    let log = tempdir().expect("log");
    let handle = start_daemon(repo.path(), runtime.path(), true, true);
    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    let resp = client
        .semantic(semantic_req(
            "lib.rs",
            WireSemanticOperation::Hover,
            Some(4),
            "normal",
            Some(log.path()),
        ))
        .expect("hover");
    assert!(resp.ok);
    assert_eq!(handle.lsp_pool().session_count(), 1);
    drop(client);
    handle.shutdown().expect("shutdown");
    assert_eq!(read_counter(&log.path().join("shutdown.count")), 1);
    assert_eq!(read_counter(&log.path().join("exit.count")), 1);
}

fn bump_counter(path: &Path) -> usize {
    let current = fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let next = current + 1;
    fs::write(path, next.to_string()).expect("write counter");
    next
}

fn read_counter(path: &Path) -> usize {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0)
}

fn record_event(dir: &Path, method: &str, uri: Option<&str>) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("events.log"))
        .expect("open events.log");
    match uri {
        Some(uri) => writeln!(file, "{method} {uri}").expect("write event"),
        None => writeln!(file, "{method}").expect("write event"),
    }
}

fn serve_mock_lsp(mode: &str, log_dir: Option<&Path>) {
    let mut reader = BufReader::new(io::stdin().lock());
    let mut writer = BufWriter::new(io::stdout().lock());
    let limits = LspLimits::default();
    let mut init_index = 0;

    while let Some(msg) = read_frame(&mut reader, &limits).expect("read mock LSP") {
        let method = msg["method"].as_str().expect("method");
        let uri = msg["params"]["textDocument"]["uri"].as_str();
        if let Some(dir) = log_dir {
            record_event(dir, method, uri);
        }
        if method == "textDocument/didOpen" {
            if mode == "warm_readiness" {
                notify_status(&mut writer, &limits, true);
            }
            if let Some(dir) = log_dir {
                bump_counter(&dir.join("open.count"));
            }
            continue;
        }
        if method == "textDocument/didChange" {
            if let Some(dir) = log_dir {
                bump_counter(&dir.join("change.count"));
            }
            continue;
        }
        if method == "textDocument/didClose" {
            if let Some(dir) = log_dir {
                bump_counter(&dir.join("close.count"));
            }
            continue;
        }
        if method == "exit" {
            if let Some(dir) = log_dir {
                bump_counter(&dir.join("exit.count"));
            }
            break;
        }
        let Some(id) = msg.get("id") else {
            continue;
        };
        let params = &msg["params"];
        if method == "initialize"
            && let Some(dir) = log_dir
        {
            init_index = bump_counter(&dir.join("init.count"));
        }
        if mode == "crash_once" && init_index == 1 && method == "textDocument/definition" {
            return;
        }
        if method == "shutdown"
            && let Some(dir) = log_dir
        {
            bump_counter(&dir.join("shutdown.count"));
        }
        if method == "workspace/diagnostic" && mode == "ws_diag_unsupported" {
            let err_resp = json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": "method not found"}
            });
            write_frame(&mut writer, &err_resp, &limits).expect("write mock err");
            continue;
        }
        let range = json!({"start":{"line":0,"character":7},"end":{"line":0,"character":12}});
        let lib_uri = params["textDocument"]["uri"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let root_uri = log_dir
                    .and_then(|d| fs::read_to_string(d.join("root_uri.txt")).ok())
                    .unwrap_or_default();
                format!("{root_uri}/lib.rs")
            });
        let result = match method {
            "initialize" => {
                if let (Some(dir), Some(root_uri)) = (log_dir, params["rootUri"].as_str()) {
                    let _ = fs::write(dir.join("root_uri.txt"), root_uri);
                }
                let mut initialized = json!({"capabilities":{
                    "callHierarchyProvider":true,
                    "typeHierarchyProvider":true,
                    "diagnosticProvider":{"interFileDependencies":false,"workspaceDiagnostics":true}
                }});
                if mode == "warm_readiness" {
                    initialized["serverInfo"] = json!({"name":"rust-analyzer"});
                }
                initialized
            }
            "textDocument/hover" => {
                if mode == "warm_readiness" {
                    notify_status(&mut writer, &limits, false);
                }
                json!({"contents":{"kind":"plaintext","value":"fn alpha()"},"range":range})
            }
            "textDocument/definition" => {
                json!({"uri":params["textDocument"]["uri"],"range":range})
            }
            "textDocument/references" => {
                let range2 =
                    json!({"start":{"line":1,"character":7},"end":{"line":1,"character":11}});
                json!([
                    {"uri":params["textDocument"]["uri"],"range":range},
                    {"uri":params["textDocument"]["uri"],"range":range2}
                ])
            }
            "textDocument/documentSymbol" => {
                json!([
                    {
                        "name":"alpha",
                        "kind":12,
                        "range":range,
                        "selectionRange":range,
                        "children":[
                            {"name":"inner","kind":13,"range":range,"selectionRange":range}
                        ]
                    },
                    {"name":"beta","kind":12,"range":range,"selectionRange":range}
                ])
            }
            "textDocument/diagnostic" => json!({"kind":"full","items":[
                {"range":range,"severity":1,"message":"err"},
                {"range":range,"severity":2,"message":"warn","code":"W1"}
            ]}),
            "textDocument/prepareCallHierarchy" => json!([{
                "name": "alpha",
                "kind": 12,
                "uri": params["textDocument"]["uri"],
                "range": range,
                "selectionRange": range
            }]),
            "callHierarchy/incomingCalls" => json!([{
                "from": {
                    "name": "beta",
                    "kind": 12,
                    "uri": lib_uri,
                    "range": {"start":{"line":1,"character":7},"end":{"line":1,"character":11}},
                    "selectionRange": {"start":{"line":1,"character":7},"end":{"line":1,"character":11}}
                },
                "fromRanges": [{"start":{"line":1,"character":23},"end":{"line":1,"character":28}}]
            }]),
            "callHierarchy/outgoingCalls" => json!([]),
            "textDocument/prepareTypeHierarchy" => json!([{
                "name": "alpha",
                "kind": 23,
                "uri": params["textDocument"]["uri"],
                "range": range,
                "selectionRange": range
            }]),
            "typeHierarchy/supertypes" => json!([{
                "name": "Super",
                "kind": 11,
                "uri": lib_uri,
                "range": range,
                "selectionRange": range
            }]),
            "typeHierarchy/subtypes" => json!([{
                "name": "Sub",
                "kind": 23,
                "uri": lib_uri,
                "range": range,
                "selectionRange": range
            }]),
            "workspace/symbol" => {
                let root_uri = log_dir
                    .and_then(|d| fs::read_to_string(d.join("root_uri.txt")).ok())
                    .unwrap_or_default();
                let in_repo_uri = format!("{root_uri}/lib.rs");
                let mut syms = vec![json!({
                    "name": "alpha",
                    "kind": 12,
                    "location": {"uri": in_repo_uri, "range": range}
                })];
                if let Some(ext_uri) =
                    log_dir.and_then(|d| fs::read_to_string(d.join("ext_uri.txt")).ok())
                {
                    syms.push(json!({
                        "name": "ext_sym",
                        "kind": 12,
                        "location": {"uri": ext_uri.trim(), "range": {"start":{"line":0,"character":7},"end":{"line":0,"character":14}}}
                    }));
                }
                Value::Array(syms)
            }
            "workspace/diagnostic" => {
                let root_uri = log_dir
                    .and_then(|d| fs::read_to_string(d.join("root_uri.txt")).ok())
                    .unwrap_or_default();
                let in_repo_uri = format!("{root_uri}/lib.rs");
                json!({
                    "items": [{
                        "kind": "full",
                        "uri": in_repo_uri,
                        "items": [{"range": range, "severity": 2, "message": "ws warn", "code": "W2"}]
                    }]
                })
            }
            "shutdown" => Value::Null,
            _ => Value::Null,
        };
        let response = json!({"jsonrpc":"2.0","id":id,"result":result});
        write_frame(&mut writer, &response, &limits).expect("write mock response");
    }
}

fn notify_status(writer: &mut impl Write, limits: &LspLimits, quiescent: bool) {
    let status = json!({"jsonrpc":"2.0","method":"experimental/serverStatus",
        "params":{"quiescent":quiescent,"health":"ok"}});
    write_frame(writer, &status, limits).expect("send server status");
}

fn ide_ops_and_workspace_diagnostics() {
    let repo = make_repo();
    let runtime = runtime_dir().expect("runtime");
    let log = tempdir().expect("log");
    let handle = start_daemon(repo.path(), runtime.path(), true, true);
    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    let mut ch_req = semantic_req(
        "lib.rs",
        WireSemanticOperation::CallHierarchy,
        Some(7),
        "normal",
        Some(log.path()),
    );
    ch_req.direction = Some(WireHierarchyDirection::Both);
    let ch_payload = client
        .semantic(ch_req)
        .expect("call hierarchy")
        .into_result()
        .expect("ok call hierarchy");
    let ch_val = match ch_payload {
        ResponsePayload::Semantic { result } => Some(result),
        _ => None,
    }
    .expect("semantic payload");
    assert_eq!(ch_val["incoming"].as_array().expect("inc").len(), 1);
    assert_eq!(ch_val["incoming"][0]["item"]["name"], "beta");
    assert_eq!(ch_val["certainty"], "inferred");

    let mut th_req = semantic_req(
        "lib.rs",
        WireSemanticOperation::TypeHierarchy,
        Some(7),
        "normal",
        Some(log.path()),
    );
    th_req.direction = Some(WireHierarchyDirection::Both);
    let th_payload = client
        .semantic(th_req)
        .expect("type hierarchy")
        .into_result()
        .expect("ok type hierarchy");
    let th_val = match th_payload {
        ResponsePayload::Semantic { result } => Some(result),
        _ => None,
    }
    .expect("semantic payload");
    assert_eq!(th_val["supertypes"][0]["certainty"], "inferred");
    assert_eq!(th_val["subtypes"][0]["certainty"], "candidate");

    let ws_req = SemanticParams {
        path: None,
        language: Some("rust".to_owned()),
        operation: WireSemanticOperation::WorkspaceSymbols,
        byte_offset: None,
        new_name: None,
        end_byte_offset: None,
        include_declaration: false,
        direction: None,
        query: Some("alpha".to_owned()),
        allow_external_targets: false,
        server: Some(self_exe()),
        server_args: vec![
            "--rhumbly-mock-lsp".to_owned(),
            "normal".to_owned(),
            log.path().display().to_string(),
        ],
        limit: Some(50),
        timeout_ms: Some(5000),
    };
    let ws_payload = client
        .semantic(ws_req)
        .expect("ws symbols")
        .into_result()
        .expect("ok ws symbols");
    let ws_val = match ws_payload {
        ResponsePayload::Semantic { result } => Some(result),
        _ => None,
    }
    .expect("semantic payload");
    assert_eq!(ws_val["symbols"][0]["name"], "alpha");
    assert_eq!(ws_val["symbols"][0]["path"], "lib.rs");

    let ws_diag = client
        .diagnostics(DiagnosticsParams {
            path: None,
            language: Some("rust".to_owned()),
            workspace: true,
            allow_external_targets: false,
            severity: None,
            server: Some(self_exe()),
            server_args: vec![
                "--rhumbly-mock-lsp".to_owned(),
                "normal".to_owned(),
                log.path().display().to_string(),
            ],
            limit: Some(50),
            timeout_ms: Some(5000),
        })
        .expect("ws diag")
        .into_result()
        .expect("ok ws diag");
    let ws_diag_val = match ws_diag {
        ResponsePayload::Diagnostics { result } => Some(result),
        _ => None,
    }
    .expect("diag payload");
    assert_eq!(ws_diag_val["source"], "pull");
    assert_eq!(ws_diag_val["diagnostics"][0]["code"], "W2");

    // -32601 graceful fallback on workspace/diagnostic.
    let unsup_diag = client
        .diagnostics(DiagnosticsParams {
            path: None,
            language: Some("rust".to_owned()),
            workspace: true,
            allow_external_targets: false,
            severity: None,
            server: Some(self_exe()),
            server_args: vec![
                "--rhumbly-mock-lsp".to_owned(),
                "ws_diag_unsupported".to_owned(),
                log.path().display().to_string(),
            ],
            limit: Some(50),
            timeout_ms: Some(5000),
        })
        .expect("ws diag unsupported")
        .into_result()
        .expect("graceful empty result");
    let unsup_val = match unsup_diag {
        ResponsePayload::Diagnostics { result } => Some(result),
        _ => None,
    }
    .expect("diag payload");
    assert!(unsup_val["source"].is_null());
    assert_eq!(unsup_val["diagnostics"].as_array().expect("arr").len(), 0);

    drop(client);
    handle.shutdown().expect("shutdown");
}

fn external_targets_enforced_and_warm_reused() {
    let outer = tempdir().expect("outer");
    let repo_dir = outer.path().join("repo");
    fs::create_dir_all(&repo_dir).expect("mkdir repo");
    fs::write(repo_dir.join("lib.rs"), "pub fn alpha() -> i32 { 1 }\n").expect("write lib");
    let outside = outer.path().join("outside.rs");
    fs::write(&outside, "pub fn ext_sym() {}\n").expect("write outside");
    let ext_uri =
        rhumbly_adapters::lsp_live::uri::path_to_file_uri(&outside, None).expect("ext uri");

    let log = tempdir().expect("log");
    fs::write(log.path().join("ext_uri.txt"), &ext_uri).expect("write ext_uri.txt");

    // 1. Daemon without allow_external_targets rejects allow_external_targets: true with Unauthorized.
    let runtime1 = runtime_dir().expect("runtime1");
    let handle1 = start_daemon_with(&repo_dir, runtime1.path(), true, true, false);
    let mut client1 =
        DaemonClient::connect(handle1.socket_path(), handle1.token().as_str()).expect("connect");
    let mut req = SemanticParams {
        path: None,
        language: Some("rust".to_owned()),
        operation: WireSemanticOperation::WorkspaceSymbols,
        byte_offset: None,
        new_name: None,
        end_byte_offset: None,
        include_declaration: false,
        direction: None,
        query: Some(String::new()),
        allow_external_targets: true,
        server: Some(self_exe()),
        server_args: vec![
            "--rhumbly-mock-lsp".to_owned(),
            "normal".to_owned(),
            log.path().display().to_string(),
        ],
        limit: Some(50),
        timeout_ms: Some(5000),
    };
    let denied = client1.semantic(req.clone()).expect("denied resp");
    assert!(!denied.ok);
    assert_eq!(denied.error.expect("err").code, ErrorCode::Unauthorized);
    drop(client1);
    handle1.shutdown().expect("shutdown1");

    // 2. Daemon with allow_external_targets=true allows external when requested, and enforces false when omitted.
    let runtime2 = runtime_dir().expect("runtime2");
    let handle2 = start_daemon_with(&repo_dir, runtime2.path(), true, true, true);
    let mut client2 =
        DaemonClient::connect(handle2.socket_path(), handle2.token().as_str()).expect("connect");
    let allowed = client2
        .semantic(req.clone())
        .expect("allowed")
        .into_result()
        .expect("ok");
    let allowed_val = match allowed {
        ResponsePayload::Semantic { result } => Some(result),
        _ => None,
    }
    .expect("payload");
    assert_eq!(allowed_val["symbols"].as_array().expect("arr").len(), 2);
    assert!(
        allowed_val["symbols"]
            .as_array()
            .expect("arr")
            .iter()
            .any(|s| s["external"] == true && s["name"] == "ext_sym")
    );

    // Next request on the SAME warm session with allow_external_targets=false rejects external target!
    req.allow_external_targets = false;
    let restricted = client2
        .semantic(req)
        .expect("restricted")
        .into_result()
        .expect("ok");
    let restricted_val = match restricted {
        ResponsePayload::Semantic { result } => Some(result),
        _ => None,
    }
    .expect("payload");
    assert_eq!(restricted_val["symbols"].as_array().expect("arr").len(), 1);
    assert_eq!(restricted_val["rejected_targets"], 1);
    assert_eq!(handle2.lsp_pool().session_count(), 1);

    drop(client2);
    handle2.shutdown().expect("shutdown2");
}
