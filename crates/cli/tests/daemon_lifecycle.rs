#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use assert_cmd::{Command as Assert, cargo::cargo_bin};
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

struct Daemon {
    child: Child,
    socket: PathBuf,
    token: PathBuf,
}

impl Daemon {
    fn start(repo: &Path, socket: &Path) -> Self {
        let mut child = Command::new(cargo_bin("rhumbly"))
            .arg("--repo")
            .arg(repo)
            .args(["daemon", "start", "--idle-timeout", "60"])
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn daemon");
        let mut line = String::new();
        BufReader::new(child.stderr.take().expect("stderr"))
            .read_line(&mut line)
            .expect("read");
        assert!(line.starts_with("daemon: started"), "{line}");
        let mut token = socket.as_os_str().to_owned();
        token.push(".token");
        Self {
            child,
            socket: socket.to_path_buf(),
            token: token.into(),
        }
    }

    fn run(&self, operation: &str) {
        Assert::new(cargo_bin("rhumbly"))
            .args(["daemon", operation, "--socket"])
            .arg(&self.socket)
            .arg("--token-file")
            .arg(&self.token)
            .assert()
            .success();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Unix leaves the token file for the user to remove; Windows replaces it at the default path.
fn forget_token(daemon: &Daemon) {
    if cfg!(unix) {
        std::fs::remove_file(&daemon.token).expect("remove token");
    }
}

#[test]
fn the_default_daemon_starts_again_after_a_stop_or_a_crash() {
    let repo = tempfile::tempdir().expect("repo");
    let workspace = rhumbly_workspace::discover(repo.path()).expect("workspace");
    let socket = rhumbly_daemon::default_socket_path(&workspace.index_dir()).expect("socket");

    let mut first = Daemon::start(repo.path(), &socket);
    first.run("status");
    first.run("stop");
    assert!(first.child.wait().expect("exit").success());
    forget_token(&first);

    let mut crashed = Daemon::start(repo.path(), &socket);
    crashed.child.kill().expect("kill");
    crashed.child.wait().expect("reap");
    forget_token(&crashed);

    let mut recovered = Daemon::start(repo.path(), &socket);
    recovered.run("status");
    recovered.run("stop");
    assert!(recovered.child.wait().expect("exit").success());

    if cfg!(windows) {
        let state = socket.parent().expect("parent");
        std::fs::remove_dir_all(state).expect("remove test state");
    }
}

#[cfg(windows)]
#[test]
fn a_file_rhumbly_did_not_write_survives_beside_a_chosen_socket() {
    let repo = tempfile::tempdir().expect("repo");
    let local = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
    let runtime = tempfile::tempdir_in(Path::new(&local).join("Temp")).expect("runtime");
    let socket = runtime.path().join("chosen");
    let notes = runtime.path().join("chosen.token");
    std::fs::write(&notes, "keep me").expect("write");

    Assert::new(cargo_bin("rhumbly"))
        .arg("--repo")
        .arg(repo.path())
        .args(["daemon", "start", "--idle-timeout", "2", "--socket"])
        .arg(&socket)
        .assert()
        .failure();
    assert_eq!(std::fs::read(&notes).expect("read"), b"keep me");
}
