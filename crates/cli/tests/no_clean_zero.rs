#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]
//! An answer of zero says when nothing was checked, and `partial` says why.

use std::{fs, path::Path};

use assert_cmd::Command;
use serde_json::Value;
use tempfile::{TempDir, tempdir};

fn run(repo: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_rhumbly"))
        .args(args)
        .arg("--repo")
        .arg(repo)
        .assert()
        .success();
    String::from_utf8(output.get_output().stdout.clone()).expect("utf-8 output")
}

fn json(repo: &Path, args: &[&str]) -> Value {
    let mut args = args.to_vec();
    args.extend(["--format", "json"]);
    serde_json::from_str(&run(repo, &args)).expect("parse report")
}

fn write(repo: &Path, path: &str, text: &str) {
    let path = repo.join(path);
    fs::create_dir_all(path.parent().expect("parent")).expect("create directory");
    fs::write(path, text).expect("write file");
}

/// A web and an API directory, plus one source file that only partly parses.
fn workspace() -> TempDir {
    let repo = tempdir().expect("create workspace");
    let root = repo.path();
    write(
        root,
        "web/main.rs",
        "fn render() { layout(); }\nfn layout() {}\n",
    );
    write(root, "web/README.md", "# Rendering\n");
    write(
        root,
        "web/package.json",
        r#"{"name":"web","version":"1.0.0"}"#,
    );
    write(root, "web/Dockerfile", "FROM alpine\nEXPOSE 80\n");
    write(root, "api/main.rs", "fn serve() { external(); }\n");
    write(root, "api/README.md", "# Serving\n");
    write(
        root,
        "api/package.json",
        r#"{"name":"api","version":"1.0.0"}"#,
    );
    write(root, "api/Dockerfile", "FROM debian\nEXPOSE 81\n");
    write(root, "broken.rs", "fn whole() {}\nfn torn( {\n");
    run(root, &["index"]);
    repo
}

#[test]
fn an_unknown_name_says_it_matched_no_definition() {
    let repo = workspace();
    for args in [
        &["callers", "Missing"][..],
        &["callees", "Missing"],
        &["refs", "Missing"],
        &["symbol", "Missing"],
        &["implementations", "Missing"],
        &["path", "render", "Missing"],
        &["path", "Missing", "render"],
    ] {
        let text = run(repo.path(), args);
        assert!(
            text.starts_with("no indexed definition is named `Missing`"),
            "{args:?}: {text}"
        );
        let report = json(repo.path(), args);
        let notice = report["notices"][0].as_str().expect("notice");
        assert!(notice.contains("`Missing`"), "{args:?}: {notice}");
    }
}

#[test]
fn a_known_name_without_results_gets_no_unknown_name_notice() {
    let repo = workspace();
    for args in [
        &["callers", "render"][..],
        &["callees", "layout"],
        &["refs", "render"],
        &["refs", "external"],
        &["path", "layout", "render"],
    ] {
        let text = run(repo.path(), args);
        assert!(!text.contains("no indexed definition"), "{args:?}: {text}");
    }
}

#[test]
fn path_filters_accept_a_directory_or_a_glob_in_every_command() {
    let repo = workspace();
    for (args, results) in [
        (&["search", "main", "--mode", "path"][..], "results"),
        (&["app"], "facts"),
        (&["knowledge"], "results"),
        (&["deps"], "facts"),
    ] {
        let paths = |filter: &str| -> Vec<String> {
            let mut args = args.to_vec();
            args.extend(["--path", filter]);
            json(repo.path(), &args)[results]
                .as_array()
                .expect("results")
                .iter()
                .map(|hit| hit["path"].as_str().expect("path").to_owned())
                .collect()
        };
        let directory = paths("web");
        assert!(!directory.is_empty(), "{args:?}");
        assert!(
            directory.iter().all(|path| path.starts_with("web/")),
            "{args:?}: {directory:?}"
        );
        for same in ["web/", "./web", "web/**", "w*/**"] {
            assert_eq!(paths(same), directory, "{args:?} --path {same}");
        }
    }
    let nodes =
        |filter: &str| json(repo.path(), &["graph", "--path", filter])["total_nodes"].clone();
    assert!(nodes("web").as_u64().is_some_and(|count| count > 0));
    assert_eq!(nodes("web/**"), nodes("web"));
}

#[test]
fn a_path_filter_that_matches_no_indexed_file_is_reported() {
    let repo = workspace();
    for args in [
        &["search", "main"][..],
        &["app"],
        &["knowledge"],
        &["deps"],
        &["graph"],
    ] {
        for missing in ["we", "missing/**"] {
            let mut args = args.to_vec();
            args.extend(["--path", missing]);
            let expected = format!("--path `{missing}` matches no indexed file");
            let text = run(repo.path(), &args);
            assert_eq!(text.lines().next(), Some(expected.as_str()), "{text}");
            assert_eq!(json(repo.path(), &args)["notices"][0], expected);
        }
        let mut args = args.to_vec();
        args.extend(["--path", "broken.rs"]);
        let text = run(repo.path(), &args);
        assert!(!text.contains("matches no indexed file"), "{text}");
    }
}

fn commit_all(repo: &Path) {
    for args in [
        &["init", "-q"][..],
        &["add", "--force", "."],
        &["commit", "-qm", "base"],
    ] {
        let status = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(repo)
            .status()
            .expect("run git");
        assert!(status.success(), "{args:?}");
    }
}

/// Rhumbly does not compare these tracked files, so it must not claim that nothing changed.
#[cfg(unix)]
#[test]
fn tracked_files_outside_the_comparison_prevent_the_no_changes_claim() {
    use std::os::unix::fs::symlink;

    /// Prepares a file before the commit, or edits it afterwards.
    type Step = fn(&Path);
    let edits: [(Step, Step); 3] = [
        (
            |root| write(root, "src/secrets.rs", "fn key() {}\n"),
            |root| write(root, "src/secrets.rs", "fn key() { other(); }\n"),
        ),
        (
            |root| {
                write(root, ".gitignore", "generated.rs\n");
                write(root, "generated.rs", "fn made() {}\n");
            },
            |root| fs::remove_file(root.join("generated.rs")).expect("delete file"),
        ),
        (
            |_| {},
            |root| symlink("api/main.rs", root.join("new.rs")).expect("add link"),
        ),
    ];
    for (track, edit) in edits {
        let repo = workspace();
        track(repo.path());
        commit_all(repo.path());
        run(repo.path(), &["index"]);
        edit(repo.path());
        for args in [&["impact"][..], &["tests", "--affected"]] {
            let text = run(repo.path(), args);
            assert!(!text.contains("no changes to compare"), "{text}");
            assert!(
                text.starts_with("no changes in the files Rhumbly compares with "),
                "{text}"
            );
            assert!(!text.contains("no_impacted_tests_found"), "{text}");
            let recommendation = &json(repo.path(), args)["test_recommendation"];
            assert_eq!(recommendation["scope"], "full_suite_recommended");
            assert_eq!(
                recommendation["reasons"],
                serde_json::json!(["files_not_compared"])
            );
        }
    }
}

#[test]
fn a_clean_tree_has_no_changes_to_compare() {
    let repo = workspace();
    commit_all(repo.path());
    run(repo.path(), &["index"]);

    for args in [&["impact"][..], &["tests", "--affected"]] {
        let text = run(repo.path(), args);
        assert!(
            text.starts_with("no changes to compare: tracked file contents match "),
            "{text}"
        );
        assert!(!text.contains("no_impacted_tests_found"), "{text}");
        assert!(!text.contains("no_test_markers_found"), "{text}");
        let report = json(repo.path(), args);
        assert_eq!(
            report["test_recommendation"]["reasons"],
            serde_json::json!(["no_changes"])
        );
    }

    write(
        repo.path(),
        "web/main.rs",
        "fn render() {}\nfn layout() {}\n",
    );
    for args in [&["impact"][..], &["tests", "--affected"]] {
        let text = run(repo.path(), args);
        assert!(!text.contains("no changes to compare"), "{text}");
        assert!(text.contains("no_impacted_tests_found"), "{text}");
    }
}

#[test]
fn partial_names_the_file_that_was_only_partly_parsed() {
    let repo = workspace();
    for args in [
        &["callers", "layout"][..],
        &["refs", "layout"],
        &["symbol", "layout"],
        &["implementations", "layout"],
        &["architecture"],
        &["outline", "broken.rs"],
    ] {
        let text = run(repo.path(), args);
        assert!(text.contains("broken.rs)"), "{args:?}: {text}");
    }
    for args in [&["callers", "layout"][..], &["symbol", "layout"]] {
        let report = json(repo.path(), args);
        assert_eq!(
            report["coverage"]["languages"]["rust"]["partial_paths"],
            serde_json::json!(["broken.rs"])
        );
    }
}

#[test]
fn partial_knowledge_and_application_results_give_the_reason() {
    let repo = tempdir().expect("create workspace");
    let section = "# Heading\n\ntext\n\n";
    write(repo.path(), "large.md", &section.repeat(200_000));
    write(
        repo.path(),
        "Program.cs",
        &format!("//{}\n", " ".repeat(1_048_576)),
    );
    run(repo.path(), &["index"]);

    let text = run(repo.path(), &["knowledge"]);
    assert!(text.contains("partial"), "{text}");
    assert!(
        text.contains("large.md"),
        "{}",
        &text[..200.min(text.len())]
    );
    let text = run(repo.path(), &["app"]);
    assert!(text.contains("partial"), "{text}");
    assert!(text.contains("Program.cs"), "{text}");
}

#[test]
fn a_definition_that_cannot_be_called_is_not_reported_as_missing() {
    let repo = tempdir().expect("create workspace");
    write(repo.path(), "lib.rs", "trait Store {}\nfn torn( {\n");
    run(repo.path(), &["index"]);
    for args in [&["callers", "Store"][..], &["callees", "Store"]] {
        let text = run(repo.path(), args);
        assert!(
            text.starts_with("no indexed definition is named `Store` that can be called"),
            "{args:?}: {text}"
        );
    }
}

#[test]
fn stale_zero_results_report_a_file_change() {
    let repo = tempdir().expect("create workspace");
    write(
        repo.path(),
        "lib.rs",
        "fn alpha() { beta(); }\nfn beta() {}\n",
    );
    run(repo.path(), &["index"]);
    write(repo.path(), "lib.rs", "fn alpha() {}\n");
    for args in [
        &["callers", "beta"][..],
        &["refs", "beta"],
        &["symbol", "beta"],
    ] {
        let text = run(repo.path(), args);
        assert!(
            text.starts_with("index is behind the worktree: 0 added, 1 modified, 0 deleted"),
            "{args:?}: {text}"
        );
        assert!(!text.contains("no indexed definition"), "{args:?}: {text}");
    }
}

#[test]
fn callers_say_which_php_calls_have_no_known_class() {
    let repo = tempdir().expect("create workspace");
    let root = repo.path();
    write(
        root,
        "models.php",
        "<?php\nclass Post { public static function find() {} }\nclass Tag { public static function all() {} }\n",
    );
    write(
        root,
        "entry.php",
        "<?php\nfunction load($class) { return $class::find(); }\n",
    );
    run(root, &["index"]);

    let compact = run(root, &["callers", "Post::find"]);
    assert_eq!(
        compact.lines().next(),
        Some(
            "1 call matches by method name only and is not linked, because the class it reaches is unknown: entry.php:2; `rhumbly refs` with the method name lists every call"
        )
    );
    let report = json(root, &["callers", "Post::find"]);
    assert_eq!(report["results"], serde_json::json!([]));
    assert_eq!(
        report["unlinked_calls"],
        serde_json::json!({
            "count": 1,
            "at_least": false,
            "examples": [{"path": "entry.php", "line": 2, "column": 40}]
        })
    );

    let complete = json(root, &["callers", "Tag::all"]);
    assert!(complete.get("unlinked_calls").is_none());
}
