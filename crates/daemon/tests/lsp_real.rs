#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

mod support;
use support::runtime_dir;

use rhumbly_adapters::lsp_live::LspServerPreset;
use rhumbly_core::RelativePath;
use rhumbly_daemon::{
    DaemonClient, DaemonConfig, DaemonServer, DiagnosticsParams, ResponsePayload, SemanticParams,
    WireSemanticOperation,
};
use std::{fs, path::Path, time::Duration};
use tempfile::TempDir;

fn has_preset_binary(file: &RelativePath, root: &Path) -> bool {
    LspServerPreset::for_path(file)
        .approve(None, Vec::new(), root)
        .is_ok()
}

fn start_trusted_daemon(repo: &Path, runtime: &Path) -> rhumbly_daemon::DaemonHandle {
    let mut cfg = DaemonConfig::new(repo, runtime.join("run/rhumbly.sock"));
    cfg.request_timeout = Duration::from_secs(30);
    cfg.idle_timeout = Duration::from_secs(60);
    cfg.trust_lsp = true;
    DaemonServer::start(cfg).expect("start trusted daemon")
}

#[test]
fn real_gopls_warm_daemon_reuse_and_clean_shutdown() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    fs::write(root.join("go.mod"), "module example.com/probe\n\ngo 1.21\n").expect("write go.mod");
    let main_src = concat!(
        "package main\n\n",
        "func helper(x int) int {\n",
        "\treturn x + 1\n",
        "}\n\n",
        "func main() {\n",
        "\t_ = helper(1)\n",
        "}\n",
    );
    fs::write(root.join("main.go"), main_src).expect("write main.go");

    let main_rel = RelativePath::new("main.go").expect("rel");
    if !has_preset_binary(&main_rel, root) {
        eprintln!("skipping real_gopls_warm_daemon test: gopls not on PATH");
        return;
    }

    let runtime = runtime_dir().expect("runtime");
    let handle = start_trusted_daemon(root, runtime.path());
    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    let call_offset = main_src.find("helper(1)").expect("call offset");
    let def = client
        .semantic(SemanticParams {
            path: Some("main.go".to_owned()),
            language: None,
            operation: WireSemanticOperation::Definition,
            byte_offset: Some(call_offset),
            new_name: None,
            end_byte_offset: None,
            include_declaration: false,
            direction: None,
            query: None,
            allow_external_targets: false,
            server: None,
            server_args: Vec::new(),
            limit: Some(50),
            timeout_ms: Some(20_000),
        })
        .expect("definition")
        .into_result()
        .expect("ok definition");
    let def_json = match def {
        ResponsePayload::Semantic { result } => Some(result),
        _ => None,
    }
    .expect("expected semantic payload");
    assert_eq!(def_json["locations"][0]["path"], "main.go");
    let pid1 = handle
        .lsp_pool()
        .session_pid_for_language("go")
        .expect("gopls pid");

    let diag = client
        .diagnostics(DiagnosticsParams {
            path: Some("main.go".to_owned()),
            language: None,
            workspace: false,
            allow_external_targets: false,
            severity: None,
            server: None,
            server_args: Vec::new(),
            limit: Some(50),
            timeout_ms: Some(20_000),
        })
        .expect("diagnostics")
        .into_result()
        .expect("ok diagnostics");
    let diag_json = match diag {
        ResponsePayload::Diagnostics { result } => Some(result),
        _ => None,
    }
    .expect("expected diagnostics payload");
    assert!(diag_json["source"].is_string());
    assert_eq!(handle.lsp_pool().session_count(), 1);
    assert_eq!(handle.lsp_pool().session_pid_for_language("go"), Some(pid1));

    drop(client);
    handle.shutdown().expect("shutdown gopls daemon");
}

#[test]
fn real_rust_analyzer_warm_daemon_reuse_and_clean_shutdown() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).expect("mkdir src");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"rhumbly_daemon_lsp_probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");
    // The server runs with a cleared environment, so a rustup shim resolves the toolchain
    // from the project. Pin the probe to the repository toolchain, which ships
    // rust-analyzer, instead of relying on a rustup default (CI runners have none).
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rust-toolchain.toml"),
        root.join("rust-toolchain.toml"),
    )
    .expect("copy rust-toolchain.toml");
    let lib_src = concat!(
        "pub fn helper(x: i32) -> i32 { x + 1 }\n",
        "pub fn caller() -> i32 {\n",
        "    let unused = 5;\n",
        "    helper(1)\n",
        "}\n",
    );
    fs::write(root.join("src/lib.rs"), lib_src).expect("write src/lib.rs");

    let lib_rel = RelativePath::new("src/lib.rs").expect("rel");
    if !has_preset_binary(&lib_rel, root) {
        eprintln!("skipping real_rust_analyzer_warm_daemon test: rust-analyzer not on PATH");
        return;
    }

    let runtime = runtime_dir().expect("runtime");
    let handle = start_trusted_daemon(root, runtime.path());
    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    let call_offset = lib_src.find("helper(1)").expect("call offset");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let hover_json = loop {
        let resp = client
            .semantic(SemanticParams {
                path: Some("src/lib.rs".to_owned()),
                language: None,
                operation: WireSemanticOperation::Hover,
                byte_offset: Some(call_offset),
                new_name: None,
                end_byte_offset: None,
                include_declaration: false,
                direction: None,
                query: None,
                allow_external_targets: false,
                server: None,
                server_args: Vec::new(),
                limit: Some(50),
                timeout_ms: Some(20_000),
            })
            .expect("hover send");
        if resp.ok {
            let result = match resp.into_result().expect("ok") {
                ResponsePayload::Semantic { result } => Some(result),
                _ => None,
            }
            .expect("expected semantic payload");
            if result["hover"].is_object() {
                break result;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "rust-analyzer did not become ready within 20s"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(
        hover_json["hover"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("helper"))
    );
    let pid1 = handle
        .lsp_pool()
        .session_pid_for_language("rust")
        .expect("rust-analyzer pid");

    // A cold rust-analyzer can answer definition with no locations before it has
    // indexed the crate (readiness waiting is plan milestone M3); retry within the budget.
    let definition_deadline = std::time::Instant::now() + Duration::from_secs(20);
    let def_json = loop {
        let def = client
            .semantic(SemanticParams {
                path: Some("src/lib.rs".to_owned()),
                language: None,
                operation: WireSemanticOperation::Definition,
                byte_offset: Some(call_offset),
                new_name: None,
                end_byte_offset: None,
                include_declaration: false,
                direction: None,
                query: None,
                allow_external_targets: false,
                server: None,
                server_args: Vec::new(),
                limit: Some(50),
                timeout_ms: Some(20_000),
            })
            .expect("definition")
            .into_result()
            .expect("ok definition");
        let def_json = match def {
            ResponsePayload::Semantic { result } => Some(result),
            _ => None,
        }
        .expect("expected semantic payload");
        if def_json["locations"][0]["path"] == "src/lib.rs"
            || std::time::Instant::now() >= definition_deadline
        {
            break def_json;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(def_json["locations"][0]["path"], "src/lib.rs");
    assert_eq!(handle.lsp_pool().session_count(), 1);
    assert_eq!(
        handle.lsp_pool().session_pid_for_language("rust"),
        Some(pid1)
    );

    drop(client);
    handle.shutdown().expect("shutdown rust-analyzer daemon");
}
