#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

mod support;
use support::runtime_dir;

use rhumbly_daemon::{
    DaemonClient, DaemonCommand, DaemonConfig, DaemonError, DaemonServer, ErrorCode,
    RequestEnvelope, ResponseEnvelope, SCHEMA_VERSION, SessionToken, ct_eq,
};
use std::{
    fs,
    io::{self, BufReader, Read},
    time::{Duration, Instant},
};
use tempfile::tempdir;

#[test]
fn ct_eq_and_token_redaction() {
    assert!(ct_eq(b"abcdef", b"abcdef"));
    assert!(!ct_eq(b"abcdef", b"abcdeg"));
    assert!(!ct_eq(b"abcdef", b"abcde"));

    let token = SessionToken::generate().expect("generate token");
    assert_eq!(token.as_str().len(), 64);
    assert!(token.verify(token.as_str()));
    assert!(!token.verify("0000"));
    assert_eq!(format!("{token:?}"), "SessionToken([REDACTED])");
}

#[test]
fn unauthorized_and_repo_scope_escape_are_rejected() {
    let repo = tempdir().expect("repo");
    fs::write(repo.path().join("lib.rs"), "pub fn ping() {}\n").expect("write");
    let outside = tempdir().expect("outside dir");
    let runtime = runtime_dir().expect("create runtime");
    let mut cfg = DaemonConfig::new(repo.path(), runtime.path().join("run/rhumbly.sock"));
    cfg.request_timeout = Duration::from_secs(5);
    let handle = DaemonServer::start(cfg).expect("start");

    let mut wrong_client = DaemonClient::connect(handle.socket_path(), "wrong-token").expect("c");
    let unauth = wrong_client.ping().expect("unauth response");
    assert!(!unauth.ok);
    assert_eq!(unauth.error.expect("err").code, ErrorCode::Unauthorized);

    let missing_token = format!(
        "{{\"schema_version\":{SCHEMA_VERSION},\"request_id\":\"no-tok\",\"command\":{{\"type\":\"ping\"}}}}"
    );
    // Windows ends a connection after a frame without the token.
    #[cfg(windows)]
    let mut wrong_client = DaemonClient::connect(handle.socket_path(), "wrong-token").expect("c");
    let unauth_missing = wrong_client
        .send_raw_line(missing_token.as_bytes())
        .expect("missing token");
    assert!(!unauth_missing.ok);
    assert_eq!(
        unauth_missing.error.expect("err").code,
        ErrorCode::Unauthorized
    );

    let mut valid_client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("valid");
    let escape_env = RequestEnvelope {
        schema_version: SCHEMA_VERSION,
        request_id: "escape-1".to_owned(),
        auth_token: Some(handle.token().as_str().to_owned()),
        repo_path: Some(outside.path().to_path_buf()),
        command: DaemonCommand::Status,
    };
    let escaped = valid_client
        .send_envelope(&escape_env)
        .expect("escape response");
    assert!(!escaped.ok);
    assert_eq!(escaped.error.expect("err").code, ErrorCode::InvalidRequest);

    let unknown_field = format!(
        "{{\"schema_version\":{SCHEMA_VERSION},\"request_id\":\"unk\",\"auth_token\":\"{}\",\"extra\":1,\"command\":{{\"type\":\"ping\"}}}}",
        handle.token().as_str()
    );
    let unk_resp = valid_client
        .send_raw_line(unknown_field.as_bytes())
        .expect("unknown field");
    assert!(!unk_resp.ok);
    assert_eq!(unk_resp.error.expect("err").code, ErrorCode::InvalidRequest);
}

#[test]
fn rejection_of_a_frame_larger_than_the_socket_buffer_still_reaches_the_client() {
    let repo = tempdir().expect("repo");
    let runtime = runtime_dir().expect("create runtime");
    let mut cfg = DaemonConfig::new(repo.path(), runtime.path().join("run/rhumbly.sock"));
    cfg.max_frame_bytes = 512;
    cfg.request_timeout = Duration::from_secs(5);
    let handle = DaemonServer::start(cfg).expect("start");
    let mut client = DaemonClient::connect_with_limits(
        handle.socket_path(),
        handle.token().as_str(),
        Duration::from_secs(5),
        512,
    )
    .expect("connect");
    // Far larger than any socket buffer: the server rejects and closes mid-write, so the
    // client's write fails with a broken pipe while the error response is already queued.
    let huge_line = vec![b'a'; 8 * 1024 * 1024];
    let response = client
        .send_raw_line(&huge_line)
        .expect("server rejection is delivered despite the broken pipe");
    assert!(!response.ok);
    assert_eq!(response.error.expect("err").code, ErrorCode::InvalidRequest);
}

#[test]
fn oversized_frame_rejected_before_allocation_and_stream_recovers() {
    let repo = tempdir().expect("repo");
    let runtime = runtime_dir().expect("create runtime");
    let mut cfg = DaemonConfig::new(repo.path(), runtime.path().join("run/rhumbly.sock"));
    cfg.max_frame_bytes = 512;
    cfg.request_timeout = Duration::from_secs(5);
    let handle = DaemonServer::start(cfg).expect("start");

    let big = vec![b'x'; 4096];
    let mut slice = big.as_slice();
    let mut reader = BufReader::with_capacity(128, &mut slice);
    let mut line_buf = Vec::new();
    let read = rhumbly_daemon::wire::read_frame(&mut reader, &mut line_buf, 512).expect("read");
    assert_eq!(read, rhumbly_daemon::wire::FrameRead::TooLarge);
    assert!(line_buf.capacity() <= 512);
    assert!(
        reader.get_ref().len() > 3000,
        "read_frame must not drain remaining stream on overflow"
    );

    let mut client = DaemonClient::connect_with_limits(
        handle.socket_path(),
        handle.token().as_str(),
        Duration::from_secs(2),
        512,
    )
    .expect("connect");
    let oversized_line = format!(
        "{{\"schema_version\":1,\"request_id\":\"big\",\"auth_token\":\"{}\",\"command\":{{\"type\":\"search\",\"pattern\":\"{}\"}}}}",
        handle.token().as_str(),
        "a".repeat(1024),
    );
    let err_resp = client
        .send_raw_line(oversized_line.as_bytes())
        .expect("oversized response");
    assert!(!err_resp.ok);
    assert_eq!(err_resp.error.expect("err").code, ErrorCode::InvalidRequest);

    assert!(
        client.ping().is_err(),
        "server must close connection immediately after oversized frame"
    );

    let mut fresh =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("reconnect");
    assert!(fresh.ping().expect("ping on fresh connection").ok);
}

#[test]
fn slow_loris_frame_read_enforces_wall_clock_deadline() {
    struct TrickleReader {
        remaining: usize,
        delay: Duration,
    }

    impl Read for TrickleReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.remaining == 0 || buf.is_empty() {
                return Ok(0);
            }
            std::thread::sleep(self.delay);
            self.remaining -= 1;
            buf[0] = b'a';
            Ok(1)
        }
    }

    let trickle = TrickleReader {
        remaining: 100,
        delay: Duration::from_millis(15),
    };
    let mut reader = BufReader::with_capacity(1, trickle);
    let mut buf = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(45);
    let err = rhumbly_daemon::wire::read_frame_until(
        &mut reader,
        &mut buf,
        512,
        Some(deadline),
        |_, _| {},
    )
    .expect_err("slow-loris trickle must time out");
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
}

#[cfg(unix)]
#[test]
fn token_file_rejects_loose_permissions_and_replaces_existing_file() {
    use std::os::unix::fs::PermissionsExt;

    let base = runtime_dir().expect("base");
    let run_dir = base.path().join("run");
    fs::create_dir(&run_dir).expect("mkdir");
    fs::set_permissions(&run_dir, fs::Permissions::from_mode(0o700)).expect("chmod 0700");

    let tok_path = run_dir.join("rhumbly.token");
    fs::write(&tok_path, "stale-secret").expect("write");
    fs::set_permissions(&tok_path, fs::Permissions::from_mode(0o644)).expect("chmod 0644");

    let err = SessionToken::read_from_file(&tok_path).expect_err("must reject 0644 token file");
    assert!(matches!(err, DaemonError::UnsafePath { .. }));

    let token = SessionToken::generate().expect("generate");
    token.write_to_file(&tok_path).expect("overwrite safely");
    let mode = fs::metadata(&tok_path).expect("stat").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let loaded = SessionToken::read_from_file(&tok_path).expect("read 0600 token");
    assert_eq!(loaded.as_str(), token.as_str());
}

#[cfg(unix)]
#[test]
fn slow_loris_client_is_disconnected_at_request_deadline() {
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    let repo = tempdir().expect("repo");
    let runtime = runtime_dir().expect("create runtime");
    let mut cfg = DaemonConfig::new(repo.path(), runtime.path().join("run/slow.sock"));
    cfg.request_timeout = Duration::from_millis(120);
    cfg.idle_timeout = Duration::from_secs(5);
    let _handle = DaemonServer::start(cfg).expect("start");

    let mut stream = UnixStream::connect(runtime.path().join("run/slow.sock")).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set_read_timeout");
    stream.write_all(b"{\"schema_version\":1").expect("write");
    for _ in 0..6 {
        std::thread::sleep(Duration::from_millis(35));
        if stream.write_all(b",").is_err() {
            break;
        }
    }
    let mut resp = Vec::new();
    let start = Instant::now();
    let _ = stream.read_to_end(&mut resp);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "slow-loris connection should be closed promptly"
    );
}

#[cfg(unix)]
#[test]
fn unix_refuses_insecure_dir_symlinks_and_active_or_regular_paths() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;

    let repo = tempdir().expect("repo");
    let base = runtime_dir().expect("base");

    let insecure_dir = base.path().join("insecure");
    fs::create_dir(&insecure_dir).expect("mkdir");
    fs::set_permissions(&insecure_dir, fs::Permissions::from_mode(0o755)).expect("chmod 0755");
    let err = DaemonServer::start(DaemonConfig::new(
        repo.path(),
        insecure_dir.join("rhumbly.sock"),
    ))
    .err()
    .expect("must reject 0755 dir");
    assert!(matches!(err, DaemonError::UnsafePath { .. }));

    let real_dir = base.path().join("real");
    fs::create_dir(&real_dir).expect("mkdir");
    fs::set_permissions(&real_dir, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    let link_dir = base.path().join("link_dir");
    symlink(&real_dir, &link_dir).expect("symlink dir");
    let err = DaemonServer::start(DaemonConfig::new(
        repo.path(),
        link_dir.join("rhumbly.sock"),
    ))
    .err()
    .expect("must reject symlink parent");
    assert!(matches!(err, DaemonError::UnsafePath { .. }));

    let link_sock = real_dir.join("sym.sock");
    symlink(real_dir.join("target"), &link_sock).expect("symlink sock");
    let err = DaemonServer::start(DaemonConfig::new(repo.path(), &link_sock))
        .err()
        .expect("must reject symlink socket");
    assert!(matches!(err, DaemonError::UnsafePath { .. }));

    let reg_file = real_dir.join("regular.sock");
    fs::write(&reg_file, b"keep").expect("write");
    let err = DaemonServer::start(DaemonConfig::new(repo.path(), &reg_file))
        .err()
        .expect("must reject regular file");
    assert!(matches!(err, DaemonError::UnsafePath { .. }));
    assert_eq!(fs::read(&reg_file).expect("read"), b"keep");

    let link_tok = real_dir.join("sym.tok");
    symlink(real_dir.join("tok_target"), &link_tok).expect("symlink tok");
    let mut cfg = DaemonConfig::new(repo.path(), real_dir.join("tok_test.sock"));
    cfg.token_path = Some(link_tok);
    let err = DaemonServer::start(cfg)
        .err()
        .expect("must reject symlink token");
    assert!(matches!(err, DaemonError::UnsafePath { .. }));

    let stale_sock = real_dir.join("stale.sock");
    {
        let _active = UnixListener::bind(&stale_sock).expect("bind active");
        let err = DaemonServer::start(DaemonConfig::new(repo.path(), &stale_sock))
            .err()
            .expect("must refuse active socket");
        assert!(matches!(err, DaemonError::UnsafePath { .. }));
    }
    let handle = DaemonServer::start(DaemonConfig::new(repo.path(), &stale_sock))
        .expect("must clean stale socket and bind");
    assert!(handle.socket_path().exists());
    handle.shutdown().expect("shutdown");
}

#[test]
fn idle_timeout_stops_daemon_and_cleans_socket() {
    let repo = tempdir().expect("repo");
    let runtime = runtime_dir().expect("runtime");
    let mut cfg = DaemonConfig::new(repo.path(), runtime.path().join("run/idle.sock"));
    cfg.idle_timeout = Duration::from_millis(80);
    cfg.request_timeout = Duration::from_secs(1);

    let mut handle = DaemonServer::start(cfg).expect("start");
    let sock = handle.socket_path().to_path_buf();
    assert!(sock.exists());

    handle.wait().expect("wait for idle shutdown");
    assert!(!sock.exists());
}

#[test]
fn a_wrong_token_cannot_stop_the_daemon() {
    let repo = tempdir().expect("repo");
    let runtime = runtime_dir().expect("runtime");
    let cfg = DaemonConfig::new(repo.path(), runtime.path().join("run/auth.sock"));
    let handle = DaemonServer::start(cfg).expect("start");

    for wrong in ["", "wrong-token"] {
        let mut client = DaemonClient::connect(handle.socket_path(), wrong).expect("connect");
        let response = client.shutdown().expect("response");
        assert_eq!(response.error.expect("err").code, ErrorCode::Unauthorized);
    }
    assert!(handle.is_running());
    handle.shutdown().expect("shutdown");
}

#[test]
fn a_second_daemon_cannot_take_over_a_running_one() {
    let repo = tempdir().expect("repo");
    let runtime = runtime_dir().expect("runtime");
    let config = DaemonConfig::new(repo.path(), runtime.path().join("run/one.sock"));
    let first = DaemonServer::start(config.clone()).expect("start");

    let second = DaemonServer::start(config).err().expect("must refuse");
    assert!(matches!(second, DaemonError::UnsafePath { .. }), "{second}");

    let mut client =
        DaemonClient::connect(first.socket_path(), first.token().as_str()).expect("connect");
    assert!(client.ping().expect("ping").ok);
    drop(client);
    first.shutdown().expect("shutdown");
}

#[test]
fn a_silent_or_dropped_connection_does_not_stop_the_daemon() {
    let repo = tempdir().expect("repo");
    let runtime = runtime_dir().expect("runtime");
    let mut cfg = DaemonConfig::new(repo.path(), runtime.path().join("run/drop.sock"));
    cfg.request_timeout = Duration::from_millis(100);
    cfg.max_concurrent_requests = 1;
    let handle = DaemonServer::start(cfg).expect("start");

    for _ in 0..20 {
        drop(DaemonClient::connect(handle.socket_path(), "x").expect("connect"));
    }
    let _silent = DaemonClient::connect(handle.socket_path(), "x").expect("connect");
    std::thread::sleep(Duration::from_millis(250));

    let mut client =
        DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("reconnect");
    assert!(client.ping().expect("ping").ok);
    drop(client);
}

/// macOS refuses to set a timeout on a socket that its peer has closed. The rejection that the
/// peer wrote before closing must still reach the caller.
#[cfg(unix)]
#[test]
fn a_connection_closed_by_a_busy_daemon_still_delivers_the_rejection() {
    use std::io::Write;
    let runtime = runtime_dir().expect("runtime");
    let socket = runtime.path().join("busy.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
    let mut client = DaemonClient::connect(&socket, "x").expect("connect");
    let (mut peer, _) = listener.accept().expect("accept");
    let busy = ResponseEnvelope::error("", ErrorCode::Busy, "daemon busy");
    let mut frame = serde_json::to_vec(&busy).expect("frame");
    frame.push(b'\n');
    peer.write_all(&frame).expect("reject");
    drop(peer);

    client
        .set_timeout(Duration::from_secs(1))
        .expect("set a timeout on a closed connection");
    let response = client.ping().expect("the rejection");
    assert_eq!(response.error.expect("err").code, ErrorCode::Busy);

    let zero = client.set_timeout(Duration::ZERO);
    assert!(zero.is_err(), "an invalid timeout is still an error");
}

/// Turning callers away must not hold up the accept thread, however many of them stay connected.
#[test]
fn silent_rejected_connections_do_not_delay_later_callers() {
    let repo = tempdir().expect("repo");
    let runtime = runtime_dir().expect("runtime");
    let mut config = DaemonConfig::new(repo.path(), runtime.path().join("run/full.sock"));
    config.max_concurrent_requests = 1;
    let handle = DaemonServer::start(config).expect("start");
    let connect =
        || DaemonClient::connect(handle.socket_path(), handle.token().as_str()).expect("connect");

    let holder = connect();
    let waiting: Vec<_> = (0..60).map(|_| connect()).collect();
    let start = Instant::now();
    let response = connect().ping().expect("busy response");
    assert_eq!(response.error.expect("err").code, ErrorCode::Busy);
    assert!(
        start.elapsed() < Duration::from_millis(1500),
        "waited {:?}",
        start.elapsed()
    );
    drop(waiting);
    drop(holder);
}
