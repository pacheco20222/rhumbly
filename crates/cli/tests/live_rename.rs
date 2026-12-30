//! Live rename previews must say when they may be incomplete (FR-03, FR-12).
#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

#[path = "live_rename/completeness.rs"]
mod completeness;
#[path = "live_rename/possible_uses.rs"]
mod possible_uses;
#[path = "../../adapters/tests/lsp_live/typescript_server.rs"]
mod typescript_server;

use assert_cmd::Command;
use rhumbly_daemon::{DaemonConfig, DaemonServer};
use serde_json::{Value, json};
use std::{env, fs, path::Path};
use tempfile::{TempDir, tempdir};
use typescript_server::SOURCE;

const OFFSET: &str = "16";

const CASES: &[(&str, fn())] = &[
    (
        "a_file_without_edits_lists_each_use",
        possible_uses::a_file_without_edits_lists_each_use,
    ),
    (
        "an_unedited_use_in_an_edited_file_is_listed",
        possible_uses::an_unedited_use_in_an_edited_file_is_listed,
    ),
    (
        "a_php_variable_is_not_a_use_of_a_method",
        possible_uses::a_php_variable_is_not_a_use_of_a_method,
    ),
    (
        "a_long_list_is_cut_and_counted",
        possible_uses::a_long_list_is_cut_and_counted,
    ),
    (
        "a_file_in_an_ignored_folder_is_not_checked",
        completeness::a_file_in_an_ignored_folder_is_not_checked,
    ),
    (
        "a_file_of_an_unknown_language_is_not_checked",
        completeness::a_file_of_an_unknown_language_is_not_checked,
    ),
    (
        "php_names_match_in_any_case",
        completeness::php_names_match_in_any_case,
    ),
    (
        "a_dropped_file_operation_is_unconfirmed",
        completeness::a_dropped_file_operation_is_unconfirmed,
    ),
    (
        "unreadable_text_is_not_checked",
        completeness::unreadable_text_is_not_checked,
    ),
    (
        "a_file_inside_a_worktree_copy_keeps_its_edits",
        a_file_inside_a_worktree_copy_keeps_its_edits,
    ),
    (
        "a_running_daemon_waits_for_the_project",
        a_running_daemon_waits_for_the_project,
    ),
    (
        "loaded_project_without_other_uses_has_no_gaps",
        completeness::loaded_project_without_other_uses_has_no_gaps,
    ),
    (
        "unloaded_project_reports_the_files_left_out",
        completeness::unloaded_project_reports_the_files_left_out,
    ),
    (
        "unloaded_project_without_other_uses_is_unconfirmed",
        completeness::unloaded_project_without_other_uses_is_unconfirmed,
    ),
    (
        "loaded_project_reports_files_it_does_not_include",
        completeness::loaded_project_reports_files_it_does_not_include,
    ),
    (
        "only_whole_names_in_editable_files_count",
        completeness::only_whole_names_in_editable_files_count,
    ),
    (
        "other_languages_check_files_but_not_loading",
        completeness::other_languages_check_files_but_not_loading,
    ),
    (
        "a_position_without_a_name_is_unconfirmed",
        completeness::a_position_without_a_name_is_unconfirmed,
    ),
    (
        "a_cut_preview_is_unconfirmed",
        completeness::a_cut_preview_is_unconfirmed,
    ),
    (
        "warm_sessions_wait_for_each_project",
        warm_sessions_wait_for_each_project,
    ),
    ("unsupported_rename_says_why", unsupported_rename_says_why),
    ("clean_diagnostics_say_so", clean_diagnostics_say_so),
];

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "--mock") {
        typescript_server::serve(&args[2]);
        return;
    }
    // An argument selects cases by name, as in the standard test harness.
    let filter = args.get(1).map_or("", String::as_str);
    for (name, case) in CASES {
        if name.contains(filter) {
            case();
            eprintln!("{name}: ok");
        }
    }
}

fn repository(files: &[(&str, &str)]) -> TempDir {
    let repo = tempdir().expect("repository");
    for (path, text) in files {
        let path = repo.path().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        fs::write(path, text).expect("fixture file");
    }
    repo
}

fn run(repo: &Path, format: &str, mode: &str, command: &[&str]) -> String {
    let server = env::current_exe().expect("test executable");
    let result = Command::new(env!("CARGO_BIN_EXE_rhumbly"))
        .arg("--repo")
        .arg(repo)
        .args(["--format", format])
        .args(command)
        .arg("--trust-lsp")
        .arg("--server")
        .arg(server)
        .args(["--server-arg=--mock", "--server-arg", mode])
        .assert()
        .success();
    String::from_utf8(result.get_output().stdout.clone()).expect("UTF-8 output")
}

fn rename_at(repo: &Path, path: &str, mode: &str, offset: &str) -> Value {
    let command = [
        "semantic",
        "rename",
        path,
        "--offset",
        offset,
        "--new-name",
        "renamed",
    ];
    serde_json::from_str(&run(repo, "json", mode, &command)).expect("JSON preview")
}

fn rename(repo: &Path, path: &str, mode: &str) -> Value {
    rename_at(repo, path, mode, OFFSET)
}

fn rename_text(repo: &Path, path: &str, mode: &str) -> String {
    let command = [
        "semantic",
        "rename",
        path,
        "--offset",
        OFFSET,
        "--new-name",
        "renamed",
    ];
    run(repo, "compact", mode, &command)
}

fn edits(report: &Value) -> usize {
    report["preview"]["edits"].as_array().expect("edits").len()
}

/// MCP uses the same session pool as the daemon.
fn warm_sessions_wait_for_each_project() {
    let repo = repository(&[
        ("one/tsconfig.json", "{}"),
        ("one/a.ts", SOURCE),
        ("two/tsconfig.json", "{}"),
        ("two/a.ts", SOURCE),
    ]);
    let server = env::current_exe().expect("test executable");
    let mut input = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    ];
    for (id, path) in [(2, "one/a.ts"), (3, "two/a.ts")] {
        input.push(
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
            "name":"semantic","arguments":{
                "operation":"rename","path":path,"byte_offset":16,"new_name":"renamed",
                "trust_lsp":true,"server":server,"server_args":["--mock","loads"]
            }}}),
        );
    }
    let input: String = input.iter().map(|line| format!("{line}\n")).collect();
    let result = Command::new(env!("CARGO_BIN_EXE_rhumbly"))
        .arg("--repo")
        .arg(repo.path())
        .args(["mcp", "--trust-lsp", "--allow-lsp-server-override"])
        .timeout(std::time::Duration::from_secs(20))
        .write_stdin(input)
        .assert()
        .success();
    let output = String::from_utf8(result.get_output().stdout.clone()).expect("UTF-8 output");
    for (id, other) in [(2, "two/a.ts"), (3, "one/a.ts")] {
        let reply = output
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("JSON-RPC reply"))
            .find(|reply| reply["id"] == id)
            .expect("tool reply");
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .expect("tool text");
        let report: Value = serde_json::from_str(text).expect("tool report");
        assert_eq!(edits(&report), 3, "{report}");
        let completeness = &report["completeness"];
        assert_eq!(completeness["reasons"], json!(["name_in_other_files"]));
        assert_eq!(completeness["examples"], json!([other]));
    }
}

fn unsupported_rename_says_why() {
    let repo = repository(&[("a.php", "<?php\nfunction f() {}\n"), ("a.rs", SOURCE)]);
    let php = rename_text(repo.path(), "a.php", "no_rename");
    assert!(php.contains("does not support"), "{php}");
    assert!(php.contains("--server phpactor"), "{php}");
    let rust = rename_text(repo.path(), "a.rs", "no_rename");
    assert!(rust.contains("does not support"), "{rust}");
    assert!(!rust.contains("phpactor"), "{rust}");
}

fn clean_diagnostics_say_so() {
    let repo = repository(&[("a.rs", SOURCE)]);
    let text = run(
        repo.path(),
        "compact",
        "silent",
        &["diagnostics", "--path", "a.rs"],
    );
    assert_eq!(text, "0 diagnostics\n");
}

fn a_file_inside_a_worktree_copy_keeps_its_edits() {
    let repo = repository(&[
        (".git/HEAD", "ref: refs/heads/main\n"),
        (".git/config", "[core]\n\trepositoryformatversion = 0\n"),
        (".git/objects/keep", ""),
        (".git/refs/keep", ""),
        ("copies/x/a.rs", SOURCE),
        ("copies/x/.git", "gitdir: ../../.git/worktrees/x\n"),
        ("a.rs", SOURCE),
    ]);
    let report = rename(repo.path(), "copies/x/a.rs", "silent");
    assert_eq!(edits(&report), 1, "{report}");
    assert_eq!(report["completeness"]["examples"], json!(["a.rs"]));
}

fn a_running_daemon_waits_for_the_project() {
    let repo = repository(&[("tsconfig.json", "{}"), ("a.ts", SOURCE)]);
    let workspace = rhumbly_workspace::discover(repo.path()).expect("workspace");
    let socket = rhumbly_daemon::default_socket_path(&workspace.index_dir()).expect("socket");
    let mut config = DaemonConfig::new(repo.path(), &socket);
    config.token_path = Some(socket.with_file_name("socket.token"));
    config.trust_lsp = true;
    config.allow_lsp_server_override = true;
    let daemon = DaemonServer::start(config).expect("start daemon");
    let report = rename(repo.path(), "a.ts", "loads");
    assert_eq!(daemon.lsp_pool().session_count(), 1, "daemon not used");
    assert_eq!(edits(&report), 3, "{report}");
    assert_eq!(
        report["completeness"]["status"], "no_gaps_found",
        "{report}"
    );
    daemon.shutdown().expect("stop daemon");
    if cfg!(windows) {
        std::fs::remove_dir_all(socket.parent().expect("parent")).expect("remove test state");
    }
}
