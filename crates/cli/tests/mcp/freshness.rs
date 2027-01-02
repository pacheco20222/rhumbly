use super::{call, cli_json, indexed_repo, response_for, rhumbly, session, text};
use predicates::prelude::*;
use serde_json::{Value, json};
use std::{fs, path::Path};

const REMEDY: &str = "run `rhumbly index`";
const AST_PATTERN: &str = "(function_item name: (identifier) @name)";
const CYPHER: &str = "MATCH (n:symbol) RETURN n.name";

fn drift_notice(added: u32, modified: u32, deleted: u32) -> String {
    format!(
        "index is behind the worktree: {added} added, {modified} modified, {deleted} deleted; results can miss them; {REMEDY}"
    )
}

fn cli_report(repo: &Path, arguments: &[&str]) -> Value {
    serde_json::from_str(&cli_json(repo, arguments)).expect("parse CLI")
}

fn assert_freshness(report: &Value, expected: &str, label: &str) {
    let freshness = report
        .get("snapshot")
        .map_or(&report["freshness"], |snapshot| &snapshot["freshness"]);
    assert_eq!(freshness, expected, "{label}: {report}");
}

fn assert_stale(report: &Value, notice: &str, label: &str) {
    assert_freshness(report, "stale", label);
    let notice_count = report["notices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| **entry == notice)
        .count();
    assert_eq!(notice_count, 1, "{label}: {report}");
}

fn assert_strict_failure(repo: &Path, arguments: &[&str]) {
    rhumbly(repo)
        .args(arguments)
        .arg("--strict")
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(REMEDY));
}

#[test]
fn source_query_families_report_a_new_source_file() {
    let repo = indexed_repo();
    let root = repo.path();
    let context = cli_report(root, &["context", "refresh_cache"]);
    let handle = context["items"][0]["handle"].as_str().expect("handle");

    fs::write(root.join("new.rs"), "fn fresh_match() { reload(); }\nfn reload() {}\ntrait Job {}\nstruct NewJob;\nimpl Job for NewJob {}\n")
        .expect("add source");
    let cases: &[(&[&str], Value, bool)] = &[
        (
            &[
                "search",
                "fresh_match",
                "--mode",
                "literal",
                "--path",
                "*.rs",
            ],
            json!({"pattern":"fresh_match","mode":"literal","path":"*.rs"}),
            true,
        ),
        (
            &["search", AST_PATTERN, "--mode", "ast", "--language", "rust"],
            json!({"pattern":AST_PATTERN,"mode":"ast","language":"rust"}),
            true,
        ),
        (
            &["symbol", "fresh_match", "--lang", "rust"],
            json!({"query":"fresh_match","lang":"rust"}),
            true,
        ),
        (&["outline", "new.rs"], json!({"path":"new.rs"}), false),
        (
            &["refs", "reload", "--lang", "rust"],
            json!({"query":"reload","lang":"rust"}),
            true,
        ),
        (
            &["callers", "reload", "--lang", "rust"],
            json!({"query":"reload","lang":"rust"}),
            true,
        ),
        (
            &["callees", "refresh_cache", "--lang", "rust"],
            json!({"query":"refresh_cache","lang":"rust"}),
            true,
        ),
        (
            &["path", "refresh_cache", "reload", "--lang", "rust"],
            json!({"from":"refresh_cache","to":"reload","lang":"rust"}),
            true,
        ),
        (&["implementations", "Job"], json!({"query":"Job"}), true),
        (&["graph", "--path", "*.rs"], json!({"path":"*.rs"}), true),
        (&["architecture"], json!({}), true),
        (&["query", "--match", CYPHER], json!({"match":CYPHER}), true),
        (
            &["context", "refresh_cache", "--lang", "rust"],
            json!({"task":"refresh_cache","lang":"rust"}),
            true,
        ),
        (&["expand", handle], json!({"handle":handle}), false),
    ];

    assert_query_cases(root, cases);
}

#[test]
fn app_dependencies_and_knowledge_report_new_indexable_inputs() {
    for (path, source, arguments, parameters, excluded) in [
        (
            "Dockerfile",
            "FROM alpine:3\n",
            &["app"][..],
            json!({}),
            &["app", "--path", "lib.rs"][..],
        ),
        (
            "package.json",
            r#"{"name":"ui","dependencies":{"react":"^19.0.0"}}"#,
            &["deps", "--ecosystem", "npm"][..],
            json!({"ecosystem":"npm"}),
            &["deps", "--ecosystem", "cargo"][..],
        ),
        (
            "README.md",
            "# New policy\n",
            &["knowledge"][..],
            json!({}),
            &["knowledge", "--path", "lib.rs"][..],
        ),
    ] {
        let repo = indexed_repo();
        fs::write(repo.path().join(path), source).expect("add input");
        assert_query_cases(repo.path(), &[(arguments, parameters, true)]);
        assert_freshness(&cli_report(repo.path(), excluded), "fresh", path);
    }
}

fn assert_query_cases(root: &Path, cases: &[(&[&str], Value, bool)]) {
    let mut requests = Vec::new();
    for (index, &(arguments, ref parameters, strict)) in cases.iter().enumerate() {
        let id = u32::try_from(index).expect("request index") * 2 + 1;
        requests.push(call(id, arguments[0], parameters.clone()));
        if strict {
            let mut parameters = parameters.clone();
            parameters["strict"] = json!(true);
            requests.push(call(id + 1, arguments[0], parameters));
        }
    }
    let responses = session(root, &requests);
    let notice = drift_notice(1, 0, 0);
    for (index, &(arguments, _, strict)) in cases.iter().enumerate() {
        let id = u32::try_from(index).expect("request index") * 2 + 1;
        let cli = cli_report(root, arguments);
        let response = response_for(&responses, id);
        assert_eq!(response["result"]["isError"], false, "{response}");
        let mcp: Value = serde_json::from_str(text(response)).expect("parse MCP");
        assert_stale(&cli, &notice, &format!("CLI {arguments:?}"));
        assert_stale(&mcp, &notice, &format!("MCP {arguments:?}"));
        if strict {
            assert_strict_failure(root, arguments);
            let response = response_for(&responses, id + 1);
            assert_eq!(
                response["result"]["isError"], true,
                "{arguments:?}: {response}"
            );
            assert!(text(response).contains(REMEDY), "{arguments:?}: {response}");
        }
    }
}

#[test]
fn index_drift_counts_modified_deleted_and_renamed_paths() {
    for (change, counts) in [
        ("modify", (0, 1, 0)),
        ("delete", (0, 0, 1)),
        ("rename", (1, 0, 1)),
    ] {
        let repo = indexed_repo();
        let root = repo.path();
        let indexed = root.join("lib.rs");
        match change {
            "modify" => {
                fs::write(indexed, "fn new_definition() {}\n").expect("edit indexed source")
            }
            "delete" => fs::remove_file(indexed).expect("delete indexed source"),
            "rename" => fs::rename(indexed, root.join("other.rs")).expect("rename indexed source"),
            _ => unreachable!(),
        }

        let arguments = ["search", "new_definition", "--mode", "literal"];
        let report = cli_report(root, &arguments);
        assert_stale(&report, &drift_notice(counts.0, counts.1, counts.2), change);
        assert_strict_failure(root, &arguments);
    }
}

#[test]
fn language_and_path_filters_exclude_unrelated_changes() {
    let repo = indexed_repo();
    let root = repo.path();
    fs::create_dir(root.join("outside")).expect("create other directory");
    let cases: &[&[&str]] = &[
        &["search", AST_PATTERN, "--mode", "ast", "--language", "rust"],
        &[
            "search",
            AST_PATTERN,
            "--mode",
            "ast",
            "--language",
            "rust",
            "--path",
            "lib.rs",
        ],
        &["search", "reload", "--mode", "literal", "--path", "lib.rs"],
        &["symbol", "reload", "--lang", "rust"],
        &["graph", "--path", "lib.rs"],
        &["context", "refresh_cache", "--lang", "rust"],
    ];
    for arguments in cases {
        assert_freshness(
            &cli_report(root, arguments),
            "fresh",
            &format!("{arguments:?}"),
        );
    }

    fs::write(root.join("outside/add.py"), "def reload(): pass\n").expect("add Python source");
    for arguments in cases {
        assert_freshness(
            &cli_report(root, arguments),
            "fresh",
            &format!("{arguments:?}"),
        );
        rhumbly(root)
            .args(*arguments)
            .arg("--strict")
            .assert()
            .success();
    }

    fs::write(root.join("outside/add.rs"), "fn reload() {}\n").expect("add Rust source");
    for arguments in cases.iter().filter(|args| args.contains(&"--path")) {
        assert_freshness(
            &cli_report(root, arguments),
            "fresh",
            &format!("{arguments:?}"),
        );
        rhumbly(root)
            .args(*arguments)
            .arg("--strict")
            .assert()
            .success();
    }
}

#[test]
fn unindexed_queries_give_the_index_remedy() {
    let repo = tempfile::tempdir().expect("create workspace");

    rhumbly(repo.path())
        .args(["search", "reload"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(REMEDY));
    let responses = session(
        repo.path(),
        &[call(1, "search", json!({"pattern":"reload"}))],
    );
    let response = response_for(&responses, 1);
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert!(text(response).contains(REMEDY), "{response}");
}

#[test]
fn linked_worktree_drift_does_not_leak_into_the_main_worktree() {
    let fixture = tempfile::tempdir().expect("create Git fixture");
    let main = fixture.path().join("main");
    let linked = fixture.path().join("linked");
    index_git_fixture(&main);
    git(&main, &["worktree", "add", "-q", "--detach", "../linked"]);
    rhumbly(&linked).arg("index").assert().success();

    fs::write(linked.join("new.rs"), "fn fresh_match() {}\n").expect("edit linked worktree");

    let arguments = ["search", "fresh_match", "--mode", "literal"];
    assert_freshness(&cli_report(&main, &arguments), "fresh", "main worktree");
    assert_stale(
        &cli_report(&linked, &arguments),
        &drift_notice(1, 0, 0),
        "linked worktree",
    );
}

#[test]
fn revision_only_change_keeps_content_search_fresh() {
    let fixture = tempfile::tempdir().expect("create Git fixture");
    let repo = fixture.path().join("main");
    index_git_fixture(&repo);
    git(
        &repo,
        &["commit", "-q", "--allow-empty", "-m", "metadata only"],
    );

    let report = cli_report(&repo, &["search", "reload", "--strict"]);
    assert_freshness(&report, "fresh", "only HEAD changed");
    assert_eq!(report["results"].as_array().expect("results").len(), 1);
    assert!(report.get("notices").is_none(), "{report}");
}

fn index_git_fixture(root: &Path) {
    fs::create_dir(root).expect("create main worktree");
    git(root, &["init", "-q"]);
    fs::write(root.join("lib.rs"), "fn reload() {}\n").expect("write source");
    git(root, &["add", "lib.rs"]);
    git(root, &["commit", "-q", "-m", "fixture"]);
    rhumbly(root).arg("index").assert().success();
}

fn git(root: &Path, arguments: &[&str]) {
    assert_cmd::Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("absent-git-config"))
        .env("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z")
        .args([
            "-c",
            "user.name=Rhumbly Tests",
            "-c",
            "user.email=rhumbly@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(arguments)
        .assert()
        .success();
}
