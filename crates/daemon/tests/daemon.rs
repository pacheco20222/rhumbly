#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

mod support;
use support::runtime_dir;

use rhumbly_daemon::{
    DaemonClient, DaemonConfig, DaemonServer, ErrorCode, ResponsePayload,
    wire::{ContextParams, SearchParams, SymbolParams, WireSearchMode},
};
use rhumbly_search::{
    BudgetFormat, DEFAULT_BUDGET_BYTES, DEFAULT_LIMIT, DEFAULT_TIMEOUT, SearchMode, SearchRequest,
};
use std::{fs, path::Path, sync::atomic::Ordering, time::Duration};
use tempfile::tempdir;

fn make_repo() -> tempfile::TempDir {
    let dir = tempdir().expect("create temp repo");
    fs::write(
        dir.path().join("lib.rs"),
        "pub fn refresh_token(seed: u32) -> u32 {\n    seed + 1\n}\n",
    )
    .expect("write lib.rs");
    dir
}

fn start_test_daemon(
    repo: &Path,
    base_dir: &Path,
    max_frame_bytes: usize,
    max_concurrent: usize,
) -> rhumbly_daemon::DaemonHandle {
    let runtime_dir = base_dir.join("run");
    let mut config = DaemonConfig::new(repo, runtime_dir.join("rhumbly.sock"));
    config.token_path = Some(runtime_dir.join("rhumbly.token"));
    config.max_frame_bytes = max_frame_bytes;
    config.max_concurrent_requests = max_concurrent;
    config.request_timeout = Duration::from_secs(5);
    config.idle_timeout = Duration::from_secs(30);
    DaemonServer::start(config).expect("start daemon")
}

#[cfg(unix)]
#[test]
fn unix_socket_and_token_permissions_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let repo = make_repo();
    let base = runtime_dir().expect("create runtime base");
    let handle = start_test_daemon(repo.path(), base.path(), 1024 * 1024, 4);
    let runtime = base.path().join("run");

    let dir_mode = fs::metadata(&runtime)
        .expect("stat runtime")
        .permissions()
        .mode()
        & 0o777;
    let sock_mode = fs::metadata(handle.socket_path())
        .expect("stat socket")
        .permissions()
        .mode()
        & 0o777;
    let tok_mode = fs::metadata(runtime.join("rhumbly.token"))
        .expect("stat token")
        .permissions()
        .mode()
        & 0o777;

    assert_eq!(dir_mode, 0o700);
    assert_eq!(sock_mode, 0o600);
    assert_eq!(tok_mode, 0o600);

    let read_token =
        rhumbly_daemon::SessionToken::read_from_file(&runtime.join("rhumbly.token")).expect("read");
    assert_eq!(read_token.as_str(), handle.token().as_str());
    assert_eq!(handle.token().as_str().len(), 64);

    let sock_path = handle.socket_path().to_path_buf();
    handle.shutdown().expect("shutdown");
    assert!(!sock_path.exists());
}

#[test]
fn ping_status_index_search_symbol_context_and_strict_staleness() {
    let repo = make_repo();
    let runtime = runtime_dir().expect("create runtime");
    let handle = start_test_daemon(repo.path(), runtime.path(), 1024 * 1024, 4);
    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    let pong = client.ping().expect("ping").into_result().expect("ok pong");
    assert!(matches!(
        &pong,
        ResponsePayload::Pong { pid, repo_root, .. }
        if *pid == std::process::id() && Path::new(repo_root) == rhumbly_core::simplified(handle.repo_root())
    ));

    let before_index = client.status().expect("status");
    assert!(before_index.ok);
    assert_eq!(
        before_index.snapshot.as_ref().expect("snapshot").freshness,
        "unavailable"
    );

    let indexed = client.index().expect("index");
    assert!(indexed.ok);
    assert_eq!(
        indexed.snapshot.as_ref().expect("snapshot").generation,
        Some(1)
    );
    assert!(matches!(
        indexed.into_result().expect("ok index"),
        ResponsePayload::Index {
            files_indexed: 1,
            ..
        }
    ));

    let search_resp = client
        .search(SearchParams {
            pattern: "refresh_token".to_owned(),
            mode: WireSearchMode::Auto,
            ignore_case: false,
            limit: None,
            budget_bytes: None,
            strict: true,
            timeout_ms: None,
        })
        .expect("search");
    assert!(search_resp.ok);
    assert_eq!(
        search_resp.snapshot.as_ref().expect("snapshot").freshness,
        "fresh"
    );

    let direct = rhumbly_search::search(
        repo.path(),
        &SearchRequest {
            pattern: "refresh_token".to_owned(),
            mode: SearchMode::Auto,
            language: None,
            path: None,
            ignore_case: false,
            limit: DEFAULT_LIMIT,
            budget_bytes: DEFAULT_BUDGET_BYTES,
            format: BudgetFormat::Json,
            strict: true,
            timeout: DEFAULT_TIMEOUT,
        },
    )
    .expect("direct search");

    let search_payload = search_resp.into_result().expect("ok search");
    assert!(matches!(
        &search_payload,
        ResponsePayload::Search { hits, stale_files: 0, .. }
        if hits.len() == direct.hits.len()
            && hits[0].path == direct.hits[0].path.as_str()
            && hits[0].line == direct.hits[0].line
            && hits[0].column == direct.hits[0].column
            && hits[0].provenance.certainty == direct.hits[0].provenance.certainty.as_str()
    ));

    let sym = client
        .symbol(SymbolParams {
            query: "refresh_token".to_owned(),
            kinds: vec!["function".to_owned()],
            language: Some("rust".to_owned()),
            ignore_case: false,
            limit: None,
            budget_bytes: None,
            strict: true,
            timeout_ms: None,
        })
        .expect("symbol")
        .into_result()
        .expect("ok symbol");
    assert!(matches!(
        &sym,
        ResponsePayload::Symbol { results, .. }
        if results.len() == 1 && results[0].qualified_name == "refresh_token"
    ));

    let ctx = client
        .context(ContextParams {
            task: "refresh_token".to_owned(),
            language: Some("rust".to_owned()),
            limit: None,
            budget_bytes: None,
            strict: true,
            timeout_ms: None,
        })
        .expect("context")
        .into_result()
        .expect("ok context");
    assert!(matches!(
        &ctx,
        ResponsePayload::Context { items, .. } if !items.is_empty()
    ));

    // Mutate file on disk without reindexing -> strict search must reject with StaleSnapshot.
    fs::write(
        repo.path().join("lib.rs"),
        "pub fn refresh_token(seed: u32) -> u32 {\n    seed + 2\n}\n",
    )
    .expect("edit lib.rs");

    let non_strict = client
        .search(SearchParams {
            pattern: "refresh_token".to_owned(),
            mode: WireSearchMode::Auto,
            ignore_case: false,
            limit: None,
            budget_bytes: None,
            strict: false,
            timeout_ms: None,
        })
        .expect("non-strict search");
    assert_eq!(
        non_strict.snapshot.as_ref().expect("snapshot").freshness,
        "partial"
    );

    let strict_stale = client
        .search(SearchParams {
            pattern: "refresh_token".to_owned(),
            mode: WireSearchMode::Auto,
            ignore_case: false,
            limit: None,
            budget_bytes: None,
            strict: true,
            timeout_ms: None,
        })
        .expect("strict search response");
    assert!(!strict_stale.ok);
    assert_eq!(
        strict_stale.error.expect("error").code,
        ErrorCode::StaleSnapshot
    );
}

#[test]
fn cancel_flips_active_flag_and_shutdown_cleans_socket() {
    let repo = make_repo();
    let runtime = runtime_dir().expect("create runtime");
    let mut handle = start_test_daemon(repo.path(), runtime.path(), 1024 * 1024, 4);
    let sock_path = handle.socket_path().to_path_buf();
    let mut client = DaemonClient::connect(&sock_path, handle.token().as_str()).expect("connect");

    let guard = handle
        .cancellation()
        .register("req-inflight")
        .expect("register");
    assert!(!guard.is_cancelled());

    let cancel_ack = client
        .cancel("req-inflight")
        .expect("cancel")
        .into_result()
        .expect("ok cancel");
    assert!(matches!(
        &cancel_ack,
        ResponsePayload::CancelledAck {
            target_request_id,
            was_active: true
        } if target_request_id == "req-inflight"
    ));
    assert!(guard.flag().load(Ordering::SeqCst));
    drop(guard);

    let inactive_ack = client
        .cancel("req-missing")
        .expect("cancel missing")
        .into_result()
        .expect("ok cancel missing");
    assert!(matches!(
        inactive_ack,
        ResponsePayload::CancelledAck {
            was_active: false,
            ..
        }
    ));

    let shutdown_ack = client
        .shutdown()
        .expect("shutdown")
        .into_result()
        .expect("ok shutdown");
    assert!(matches!(
        shutdown_ack,
        ResponsePayload::ShutdownAck {
            shutting_down: true
        }
    ));
    handle.wait().expect("wait for daemon exit");
    assert!(!sock_path.exists());
}

#[test]
fn bounded_concurrency_rejects_excess_connections_with_busy() {
    let repo = make_repo();
    let runtime = runtime_dir().expect("create runtime");
    let handle = start_test_daemon(repo.path(), runtime.path(), 1024 * 1024, 1);

    let mut client1 =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect 1");
    assert!(client1.ping().expect("ping 1").ok);

    let mut client2 =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect 2");
    let busy = client2.ping().expect("busy response");
    assert!(!busy.ok);
    assert_eq!(busy.request_id, "");
    assert_eq!(busy.error.expect("error").code, ErrorCode::Busy);
    drop(client2);

    #[cfg(unix)]
    {
        use std::io::Read;
        use std::os::unix::net::UnixStream;

        // Excess client that sends nothing must still get Busy + EOF immediately.
        let mut silent = UnixStream::connect(handle.socket_path()).expect("connect silent");
        silent
            .set_read_timeout(Some(Duration::from_millis(500)))
            .expect("timeout");
        let mut raw = String::new();
        silent.read_to_string(&mut raw).expect("read busy + EOF");
        let env: rhumbly_daemon::ResponseEnvelope =
            serde_json::from_str(raw.trim()).expect("parse busy envelope");
        assert!(!env.ok);
        assert_eq!(env.request_id, "");
        assert_eq!(env.error.expect("err").code, ErrorCode::Busy);
    }

    drop(client1);
    std::thread::sleep(Duration::from_millis(40));

    let mut client3 =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect 3");
    assert!(client3.ping().expect("ping 3").ok);
}
