//! `diagnostics --changed` sweeps only the files that differ from HEAD.
use super::{rhumbly, server};
use serde_json::{Value, json};
use std::{fs, path::Path, process};
use tempfile::{TempDir, tempdir};

const SOURCE: &str = "fn value() {}\n";

pub(super) fn run() {
    changed_states_are_checked_and_others_left_out();
    clean_repository_starts_no_server();
    conflicting_and_non_git_requests_are_errors();
    unchecked_files_are_named();
    changed_accepts_base_revision_and_validates_like_impact();
    folder_path_sweeps_below_folder_and_reports_left_out();
}

fn git(repo: &Path, args: &[&str]) {
    let status = process::Command::new("git")
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", repo.join("absent-git-config"))
        .args(["-c", "user.name=Rhumbly Tests"])
        .args(["-c", "user.email=rhumbly@example.invalid"])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .status()
        .expect("run Git");
    assert!(status.success(), "git {args:?}");
}

fn write(repo: &Path, name: &str, text: &str) {
    fs::write(repo.join(name), text).expect("write fixture");
}

fn repository(files: &[&str]) -> TempDir {
    let directory = tempdir().expect("create repository");
    git(directory.path(), &["init", "-q"]);
    for name in files {
        write(directory.path(), name, &format!("{SOURCE}// {name}\n"));
    }
    write(directory.path(), ".gitignore", "ignored.rs\nstarted\n");
    directory
}

fn commit(repo: &Path) {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", "initial"]);
}

fn sweep(repo: &Path, format: &str, flags: &[&str], mode: &str) -> process::Output {
    rhumbly(repo)
        .args(["--format", format, "diagnostics", "--trust-lsp"])
        .args(flags)
        .args(["--language", "rust", "--limit", "1024", "--server"])
        .arg(server())
        .args(["--server-arg=--rhumbly-mock-lsp", "--server-arg", mode])
        .output()
        .expect("run diagnostics")
}

fn stdout(repo: &Path, format: &str, flags: &[&str], mode: &str) -> String {
    let output = sweep(repo, format, flags, mode);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 output")
}

fn report(repo: &Path, flags: &[&str]) -> Value {
    serde_json::from_str(&stdout(repo, "json", flags, "normal")).expect("sweep report")
}

fn paths(report: &Value) -> Vec<&str> {
    let files = report["files"].as_object().expect("files");
    files.keys().map(String::as_str).collect()
}

fn changed_states_are_checked_and_others_left_out() {
    let directory = repository(&["staged.rs", "edited.rs", "gone.rs", "old.rs", "same.rs"]);
    let repo = directory.path();
    commit(repo);
    write(repo, "staged.rs", "fn staged() {}\n");
    git(repo, &["add", "staged.rs"]);
    write(repo, "edited.rs", "fn edited() {}\n");
    git(repo, &["rm", "-q", "gone.rs"]);
    git(repo, &["mv", "old.rs", "renamed.rs"]);
    write(repo, "untracked.rs", SOURCE);
    write(repo, "ignored.rs", SOURCE);
    write(repo, "notes.txt", "changed, but no language\n");

    let value = report(repo, &["--changed"]);
    let expected = ["edited.rs", "renamed.rs", "staged.rs", "untracked.rs"];
    assert_eq!(paths(&value), expected, "{value}");
    assert_eq!(value["scope"], "changed");
    assert_eq!(value["coverage"]["rust"]["checked"], 4, "{value}");
    assert_eq!(value["coverage"]["rust"].get("unchecked"), None);
    assert_eq!(value["truncated"], false);
    let compact = stdout(repo, "compact", &["--changed"], "normal");
    assert!(compact.starts_with("4 changed files\n"), "{compact}");
    assert_eq!(
        report(repo, &["--workspace", "--budget", "65536"]).get("scope"),
        None
    );
}

fn clean_repository_starts_no_server() {
    let directory = repository(&["lib.rs"]);
    let repo = directory.path();
    let uncommitted = report(repo, &["--changed"]);
    assert_eq!(paths(&uncommitted), ["lib.rs"], "no commits: all changed");

    commit(repo);
    let compact = stdout(repo, "compact", &["--changed"], "marker");
    assert_eq!(compact.trim_end(), "no changed files to check");
    let value: Value = serde_json::from_str(&stdout(repo, "json", &["--changed"], "marker"))
        .expect("sweep report");
    assert_eq!(value["coverage"], json!({}), "{value}");
    assert!(!repo.join("started").exists(), "no server may start");
}

fn conflicting_and_non_git_requests_are_errors() {
    let directory = repository(&["lib.rs"]);
    for flags in [&["--path", "lib.rs"][..], &["--workspace"]] {
        let flags = [&["--changed"][..], flags].concat();
        let output = sweep(directory.path(), "compact", &flags, "marker");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{stderr}");
        assert!(stderr.contains("cannot be used with"), "{stderr}");
    }
    let plain = tempdir().expect("create directory");
    write(plain.path(), "lib.rs", SOURCE);
    let output = sweep(plain.path(), "compact", &["--changed"], "marker");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success() && output.stdout.is_empty());
    assert!(stderr.contains("requires a Git repository"), "{stderr}");
    assert!(!plain.path().join("started").exists());
}

fn unchecked_files_are_named() {
    let names: Vec<String> = (0..86).map(|index| format!("f{index:02}.rs")).collect();
    let directory = repository(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let repo = directory.path();
    for flag in ["--changed", "--workspace"] {
        let flags = [flag, "--budget", "1048576"];
        let value = report(repo, &flags);
        let coverage = &value["coverage"]["rust"];
        assert_eq!(coverage["eligible"], 86, "{coverage}");
        assert_eq!(coverage["checked"], 64, "{coverage}");
        assert_eq!(coverage["unchecked"], json!(names[64..84]), "{coverage}");
        assert_eq!(value["truncated"], true);
        let compact = stdout(repo, "compact", &flags, "normal");
        let line = format!("\nnot checked (22): {}, ...\n", names[64..84].join(", "));
        assert!(compact.contains(&line), "{compact}");
    }
}

fn git_stdout(repo: &Path, args: &[&str]) -> String {
    let out = process::Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .expect("git stdout");
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout)
        .expect("utf8")
        .trim()
        .to_owned()
}

fn changed_accepts_base_revision_and_validates_like_impact() {
    let directory = repository(&["same.rs", "committed.rs", "reverted.rs"]);
    let repo = directory.path();
    let original_reverted = fs::read_to_string(repo.join("reverted.rs")).expect("read reverted");
    commit(repo);
    let base_sha = git_stdout(repo, &["rev-parse", "HEAD"]);

    write(repo, "committed.rs", "fn committed_v2() {}\n");
    write(repo, "reverted.rs", "fn temp_change() {}\n");
    write(repo, "added_in_head.rs", SOURCE);
    commit(repo);
    git(repo, &["tag", "-am", "release", "v1"]);

    // Revert `reverted.rs` in the working tree back to `base_sha` content.
    write(repo, "reverted.rs", &original_reverted);
    write(repo, "untracked.rs", SOURCE);

    for rev in ["HEAD~1", "v1~1", "v1^{}^"] {
        let value = report(repo, &["--changed", "--base", rev]);
        assert_eq!(
            paths(&value),
            ["added_in_head.rs", "committed.rs", "untracked.rs"],
            "rev {rev}: {value}"
        );
        assert_eq!(value["base_revision"], base_sha);
    }

    let blob = git_stdout(repo, &["rev-parse", "HEAD:same.rs"]);
    for bad in [
        "missing-ref",
        blob.as_str(),
        "HEAD:same.rs",
        ":/initial",
        "HEAD^{/initial}",
        "HEAD~1..HEAD",
    ] {
        let out = sweep(repo, "compact", &["--changed", "--base", bad], "marker");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && out.stdout.is_empty(),
            "{bad}: {stderr}"
        );
        assert!(
            stderr.contains("could not resolve base as a Git commit"),
            "{bad}: {stderr}"
        );
        assert!(
            !repo.join("started").exists(),
            "{bad} must not start server"
        );
    }

    let no_changed = sweep(
        repo,
        "compact",
        &["--workspace", "--base", "HEAD"],
        "marker",
    );
    assert_eq!(no_changed.status.code(), Some(2));
    for flags in [
        &["--base", "HEAD"][..],
        &["--path", "same.rs", "--base", "HEAD"],
    ] {
        assert_eq!(
            sweep(repo, "compact", flags, "marker").status.code(),
            Some(2)
        );
    }
}

fn folder_path_sweeps_below_folder_and_reports_left_out() {
    let directory = repository(&["root.rs"]);
    let repo = directory.path();
    fs::create_dir_all(repo.join("sub/nested")).expect("mkdir sub/nested");
    fs::create_dir_all(repo.join("sub_other")).expect("mkdir sub_other");
    fs::create_dir_all(repo.join("docs_only")).expect("mkdir docs_only");
    write(repo, "sub/a.rs", SOURCE);
    write(repo, "sub/nested/b.rs", SOURCE);
    write(repo, "sub/data.json", "{}\n");
    write(repo, "sub/helper.py", "x = 1\n");
    write(repo, "sub/ignored.rs", SOURCE);
    write(repo, "sub/.env", "SECRET=1\n");
    write(repo, "sub_other/extra.rs", SOURCE);
    write(repo, "docs_only/readme.md", "# docs\n");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../root.rs", repo.join("sub/link.rs")).expect("file symlink");
        std::os::unix::fs::symlink("sub", repo.join("link_dir")).expect("dir symlink");
    }

    let value = report(repo, &["--path", "sub"]);
    assert_eq!(value["scope"], "path");
    assert_eq!(value["path"], "sub");
    assert_eq!(paths(&value), ["sub/a.rs", "sub/nested/b.rs"], "{value}");
    // Ignored, secret and symlinked files are not listed at all.
    assert_eq!(value["left_out"]["unsupported_language"], 1, "{value}");
    assert_eq!(value["left_out"]["other_language"], 1, "{value}");

    let compact = stdout(repo, "compact", &["--path", "sub"], "normal");
    assert!(compact.contains("rust: 2/2 checked"), "{compact}");
    assert!(
        compact.contains("left out: 1 of an unsupported language, 1 of another language"),
        "{compact}"
    );

    // Empty / unsupported-only folder checks 0 files, starts no server, and says what was left out.
    let docs_compact = stdout(repo, "compact", &["--path", "docs_only"], "marker");
    assert!(docs_compact.contains("docs_only"), "{docs_compact}");
    assert!(
        docs_compact.contains("left out: 1 of an unsupported language"),
        "{docs_compact}"
    );
    assert!(
        !repo.join("started").exists(),
        "docs_only must not start server"
    );

    // 64-file cap applies to folder sweeps and names unchecked files.
    fs::create_dir_all(repo.join("big")).expect("mkdir big");
    for index in 0..66 {
        write(repo, &format!("big/f{index:02}.rs"), SOURCE);
    }
    let big = report(repo, &["--path", "big", "--budget", "1048576"]);
    assert_eq!(big["coverage"]["rust"]["eligible"], 66);
    assert_eq!(big["coverage"]["rust"]["checked"], 64);
    assert_eq!(big["truncated"], true);
    let big_compact = stdout(
        repo,
        "compact",
        &["--path", "big", "--budget", "1048576"],
        "normal",
    );
    assert!(
        big_compact.contains("not checked (2): big/f64.rs, big/f65.rs"),
        "{big_compact}"
    );

    #[cfg(unix)]
    {
        let escaped = sweep(repo, "compact", &["--path", "link_dir"], "marker");
        assert!(!escaped.status.success());
        let stderr = String::from_utf8_lossy(&escaped.stderr);
        assert!(
            stderr.contains("LSP URI escapes workspace scope"),
            "{stderr}"
        );
    }
}
