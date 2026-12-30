//! Where Windows keeps daemon state: only inside the user profile, whose ACL it inherits.
#![cfg(windows)]
#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

mod support;

use rhumbly_daemon::{
    DaemonClient, DaemonConfig, DaemonError, DaemonServer, ErrorCode, SessionToken,
    default_socket_path,
};
use std::{fs, net::TcpListener, path::PathBuf, time::Duration};
use support::runtime_dir;
use tempfile::tempdir;

/// Exists on every Windows installation and is readable by other users.
fn shared_dir() -> PathBuf {
    std::env::var_os("ProgramData").expect("ProgramData").into()
}

#[test]
fn state_outside_the_user_profile_is_refused() {
    let repo = tempdir().expect("repo");
    let token_path = shared_dir().join("rhumbly-test.token");
    let token = SessionToken::generate().expect("token");

    let written = token.write_to_file(&token_path).expect_err("write");
    assert!(
        matches!(written, DaemonError::UnsafePath { .. }),
        "{written}"
    );
    assert!(!token_path.exists());

    let socket = shared_dir().join("rhumbly-test.sock");
    let bound = DaemonServer::start(DaemonConfig::new(repo.path(), &socket))
        .err()
        .expect("bind");
    assert!(matches!(bound, DaemonError::UnsafePath { .. }), "{bound}");

    let connected = DaemonClient::connect(&socket, "x").err().expect("connect");
    assert!(
        matches!(connected, DaemonError::UnsafePath { .. }),
        "{connected}"
    );
}

#[test]
fn a_missing_directory_outside_the_profile_is_not_created() {
    let repo = tempdir().expect("repo");
    let missing = shared_dir().join("rhumbly-test-missing");
    let config = DaemonConfig::new(repo.path(), missing.join("socket"));
    assert!(DaemonServer::start(config).is_err());
    assert!(!missing.exists());
}

#[test]
fn a_stale_address_is_replaced_and_an_unrelated_file_is_preserved() {
    let repo = tempdir().expect("repo");
    let runtime = runtime_dir().expect("runtime");
    let stale = runtime.path().join("stale.sock");
    fs::write(&stale, "127.0.0.1:9").expect("write");
    let handle = DaemonServer::start(DaemonConfig::new(repo.path(), &stale)).expect("start");
    assert_ne!(fs::read_to_string(&stale).expect("read"), "127.0.0.1:9");
    handle.shutdown().expect("shutdown");
    assert!(!stale.exists());

    let unrelated = runtime.path().join("notes.txt");
    fs::write(&unrelated, "keep").expect("write");
    assert!(DaemonServer::start(DaemonConfig::new(repo.path(), &unrelated)).is_err());
    assert_eq!(fs::read(&unrelated).expect("read"), b"keep");
}

#[test]
fn the_default_socket_is_per_workspace_and_inside_the_profile() {
    let first = default_socket_path(&shared_dir().join("a/.rhumbly")).expect("first");
    let second = default_socket_path(&shared_dir().join("b/.rhumbly")).expect("second");
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA"));
    assert!(first.starts_with(&local), "{first:?}");
    assert_ne!(first, second);
}

#[test]
fn an_impostor_on_the_port_of_a_dead_daemon_is_not_contacted() {
    let runtime = runtime_dir().expect("runtime");
    let socket = runtime.path().join("crashed.sock");
    let impostor = TcpListener::bind("127.0.0.1:0").expect("bind");
    impostor.set_nonblocking(true).expect("nonblocking");
    let address = impostor.local_addr().expect("address").to_string();
    fs::write(&socket, address).expect("write");

    assert!(DaemonClient::connect(&socket, "token").is_err());
    // A lock file that nobody holds is what a crashed daemon leaves.
    fs::write(runtime.path().join("crashed.sock.lock"), "").expect("write");
    assert!(DaemonClient::connect(&socket, "token").is_err());
    assert!(impostor.accept().is_err(), "the impostor got a connection");
}

/// Any local account can reach the port, so a connection that has not shown the token must not
/// keep a request slot.
#[test]
fn a_frame_without_the_token_ends_its_connection() {
    let repo = tempdir().expect("repo");
    let runtime = runtime_dir().expect("runtime");
    let mut config = DaemonConfig::new(repo.path(), runtime.path().join("slot.sock"));
    config.max_concurrent_requests = 1;
    let daemon = DaemonServer::start(config).expect("start");
    let connect = |token: &str| {
        let timeout = Duration::from_secs(5);
        DaemonClient::connect_with_limits(daemon.socket_path(), token, timeout, 4096)
            .expect("connect")
    };

    let mut blank = connect("x");
    let closed = blank
        .send_raw_line(b" ")
        .expect_err("closed without a response");
    assert!(matches!(closed, DaemonError::Protocol(_)), "{closed}");

    for (line, code) in [
        (
            &br#"{"schema_version":1,"request_id":"a","command":{"type":"ping"}}"#[..],
            ErrorCode::Unauthorized,
        ),
        (&b"not json"[..], ErrorCode::InvalidRequest),
    ] {
        let mut stranger = connect("x");
        let response = stranger.send_raw_line(line).expect("response");
        assert_eq!(response.error.expect("error").code, code);
        assert!(
            stranger.send_raw_line(line).is_err(),
            "connection stayed open"
        );
    }

    std::thread::sleep(Duration::from_millis(300));
    let mut owner = connect(daemon.token().as_str());
    assert!(owner.ping().expect("ping").ok);
}

/// Clients trust the address while the endpoint lock is held, so a dead daemon's address has to be
/// gone before a new daemon takes that lock. A shared lock stops it from taking the lock at all.
#[test]
fn a_stale_address_is_removed_before_the_endpoint_lock_is_taken() {
    let repo = tempdir().expect("repo");
    let runtime = runtime_dir().expect("runtime");
    let socket = runtime.path().join("probed.sock");
    fs::write(&socket, "127.0.0.1:9").expect("write");
    let lock = fs::File::create(runtime.path().join("probed.sock.lock")).expect("lock file");
    lock.lock_shared().expect("shared lock");

    assert!(DaemonServer::start(DaemonConfig::new(repo.path(), &socket)).is_err());
    assert!(!socket.exists());
}

#[test]
fn a_live_daemons_address_survives_a_second_daemon() {
    let repo = tempdir().expect("repo");
    let runtime = runtime_dir().expect("runtime");
    let config = DaemonConfig::new(repo.path(), runtime.path().join("live.sock"));
    let first = DaemonServer::start(config.clone()).expect("start");
    let address = fs::read_to_string(first.socket_path()).expect("read");

    assert!(DaemonServer::start(config).is_err());
    assert_eq!(
        fs::read_to_string(first.socket_path()).expect("read"),
        address
    );
}
