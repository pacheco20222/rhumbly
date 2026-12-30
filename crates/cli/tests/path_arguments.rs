//! Windows: `\` in a repository path argument works like `/`.
#![cfg(windows)]
#![allow(clippy::expect_used)]

use assert_cmd::Command;
use std::fs;

#[test]
fn backslash_paths_reach_the_same_file() {
    let repo = tempfile::tempdir().expect("temporary repository");
    fs::create_dir(repo.path().join("src")).expect("source directory");
    fs::write(repo.path().join("src/main.rs"), "fn main() {}\n").expect("source file");

    Command::new(env!("CARGO_BIN_EXE_rhumbly"))
        .args(["ast", r"src\main.rs", "--repo"])
        .arg(repo.path())
        .assert()
        .success();
}

#[test]
fn outline_accepts_a_backslash_path() {
    let repo = tempfile::tempdir().expect("temporary repository");
    fs::create_dir(repo.path().join("src")).expect("source directory");
    fs::write(repo.path().join("src/main.rs"), "fn main() {}\n").expect("source file");

    Command::new(env!("CARGO_BIN_EXE_rhumbly"))
        .args(["index", "--repo"])
        .arg(repo.path())
        .assert()
        .success();

    Command::new(env!("CARGO_BIN_EXE_rhumbly"))
        .args(["outline", r"src\main.rs", "--repo"])
        .arg(repo.path())
        .assert()
        .success()
        .stdout(predicates::str::contains("main"));
}
