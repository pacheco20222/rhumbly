#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use std::{fs, path::Path, process};

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::Value;
use tempfile::{TempDir, tempdir};

#[path = "impact/base_inputs.rs"]
mod base_inputs;
#[path = "impact/changes.rs"]
mod changes;
#[path = "impact/contracts.rs"]
mod contracts;
#[path = "impact/line_endings.rs"]
mod line_endings;
#[path = "impact/output.rs"]
mod output;
#[path = "impact/reporting.rs"]
mod reporting;
#[path = "impact/test_detection.rs"]
mod test_detection;

fn rhumbly(repo: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rhumbly"));
    command.args(args).arg("--repo").arg(repo);
    command
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = process::Command::new("git")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.autocrlf=false",
        ])
        .args([
            "-c",
            "core.excludesFile=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(repo)
        .env("GIT_AUTHOR_NAME", "Rhumbly")
        .env("GIT_AUTHOR_EMAIL", "rhumbly@example.test")
        .env("GIT_COMMITTER_NAME", "Rhumbly")
        .env("GIT_COMMITTER_EMAIL", "rhumbly@example.test")
        .env("GIT_AUTHOR_DATE", "2024-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2024-01-01T00:00:00Z")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("git stdout")
}

fn write(repo: &Path, path: &str, content: impl AsRef<[u8]>) {
    let file = repo.join(path);
    fs::create_dir_all(file.parent().expect("fixture directory")).expect("create directory");
    fs::write(file, content).expect("write fixture");
}

fn repo(files: &[(&str, &str)]) -> TempDir {
    let repo = tempdir().expect("create workspace");
    git(repo.path(), &["init", "-q"]);
    for (path, content) in files {
        write(repo.path(), path, content);
    }
    git(repo.path(), &["add", "--all"]);
    git(repo.path(), &["commit", "-qm", "base"]);
    repo
}

fn report(repo: &Path, args: &[&str]) -> Value {
    let mut command = rhumbly(repo, &["impact", "--format", "json"]);
    let result = command.args(args).assert().success();
    serde_json::from_slice(&result.get_output().stdout).expect("parse impact report")
}

fn entries<'a>(report: &'a Value, key: &str) -> &'a [Value] {
    report[key].as_array().expect(key)
}

fn test_dependent<'a>(report: &'a Value, test: &Value) -> &'a Value {
    let key = test["dependent_key"].as_u64().expect("test dependent key");
    entries(report, "dependents")
        .iter()
        .find(|dependent| dependent["key"] == key)
        .expect("test resolves to a reported dependent")
}

fn indexed_change(repo: &Path) {
    write(repo, "change.rs", "fn change() -> i32 { 2 }\n");
    rhumbly(repo, &["index"]).assert().success();
}

const BEFORE: &str = "fn change() -> i32 { 1 }\n";
const CALLERS: &str = "fn direct() { change(); }\n#[test]\nfn indirect() { direct(); }\n";

#[test]
fn modified_body_reports_candidate_callers_and_transitive_tests() {
    let repo = repo(&[("change.rs", BEFORE), ("caller.rs", CALLERS)]);
    indexed_change(repo.path());

    let impact = report(repo.path(), &["--depth", "2"]);
    assert_eq!(impact["schema"], "rhumbly.impact.v2");
    assert_eq!(
        impact["base_revision"].as_str(),
        Some(git(repo.path(), &["rev-parse", "HEAD"]).trim())
    );
    let changed = &entries(&impact, "changed_symbols")[0];
    assert_eq!(changed["name"], "change");
    assert_eq!(changed["kind"], "modified");
    assert_eq!(changed["provenance"]["certainty"], "explicit");
    assert_eq!(changed["provenance"]["revision"], "worktree");

    let dependents = entries(&impact, "dependents");
    assert_eq!(dependents.len(), 2);
    assert!(dependents.iter().any(|hit| hit["name"] == "direct"));
    let tests = entries(&impact, "tests");
    assert_eq!(tests.len(), 1);
    let test = &tests[0];
    let dependent = test_dependent(&impact, test);
    assert_eq!(
        test,
        &serde_json::json!({"dependent_key": dependent["key"], "reason": "marker"})
    );
    assert_eq!(dependent["name"], "indirect");
    assert_eq!(dependent["certainty"], "candidate");
    let paths = entries(dependent, "impact_paths");
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0]["changed_symbol"]["name"], "change");
    let links = entries(&paths[0], "links");
    assert_eq!(links.len(), 2);
    assert_eq!(links[0]["caller"]["name"], "direct");
    assert_eq!(links[1]["caller"]["name"], "indirect");
    // The changed function is in another file. The test calls a function of its own file.
    assert_eq!(links[0]["certainty"], "candidate");
    assert_eq!(links[1]["certainty"], "inferred");
    for link in links {
        assert!(!link["resolver"].as_str().expect("resolver").is_empty());
    }
}

#[test]
fn affected_tests_names_the_marked_test_and_recommends_the_full_suite() {
    let repo = repo(&[("change.rs", BEFORE), ("caller.rs", CALLERS)]);
    indexed_change(repo.path());

    let mut command = rhumbly(repo.path(), &["tests", "--affected", "--format", "json"]);
    let result = command.args(["--depth", "2"]).assert().success();
    let view: Value =
        serde_json::from_slice(&result.get_output().stdout).expect("parse affected tests");
    assert_eq!(view["schema"], "rhumbly.tests.v1");
    let tests = entries(&view, "tests");
    assert_eq!(tests.len(), 1);
    assert_eq!(tests[0]["name"], "indirect");
    assert_eq!(tests[0]["path"], "caller.rs");
    assert_eq!(tests[0]["reason"], "marker");
    assert_eq!(view["recommendation"], "full_suite");
    let impact = report(repo.path(), &["--depth", "2"]);
    assert_eq!(view["test_recommendation"], impact["test_recommendation"]);
    assert!(has_reason(&view, "candidate_links"));
}

#[test]
fn tests_requires_affected_and_accepts_diff_as_the_base() {
    let repo = repo(&[("change.rs", BEFORE)]);
    rhumbly(repo.path(), &["tests"]).assert().failure();
    rhumbly(
        repo.path(),
        &["tests", "--affected", "--diff", "HEAD", "--format", "json"],
    )
    .assert()
    .success();
}

#[test]
fn a_partial_type_in_another_file_reports_callers_of_its_methods() {
    let widget = "namespace App {\n    partial class Widget {\n        // mark\n        public int Value() { return 1; }\n    }\n}\n";
    let repo = repo(&[
        ("Widget.cs", widget),
        (
            "Widget.More.cs",
            "namespace App {\n    partial class Widget {\n        public int Save() { return 2; }\n    }\n}\n",
        ),
        (
            "Caller.cs",
            "class Caller {\n    void Run(App.Widget widget) { widget.Save(); }\n}\n",
        ),
    ]);
    rhumbly(repo.path(), &["index"]).assert().success();
    write(
        repo.path(),
        "Widget.cs",
        widget.replace("// mark", "// marked"),
    );

    let impact = report(repo.path(), &[]);
    let dependents = entries(&impact, "dependents");
    let run = dependents
        .iter()
        .find(|hit| hit["name"] == "Run")
        .expect("caller of the other partial's method");
    let paths = entries(run, "impact_paths");
    assert!(
        paths
            .iter()
            .any(|path| path["changed_symbol"]["name"] == "Widget")
    );
}

#[test]
fn an_impl_in_another_file_without_the_type_is_not_a_member() {
    let host = "struct Host {\n    value: i32,\n}\n";
    let repo = repo(&[
        ("host.rs", host),
        ("extra.rs", "impl Host {\n    fn save(&self) {}\n}\n"),
        ("caller.rs", "fn run(host: Host) {\n    host.save();\n}\n"),
    ]);
    rhumbly(repo.path(), &["index"]).assert().success();
    write(repo.path(), "host.rs", host.replace("i32", "i64"));

    let impact = report(repo.path(), &[]);
    assert!(
        entries(&impact, "dependents")
            .iter()
            .all(|hit| hit["name"] != "run")
    );
}

#[test]
fn a_changed_type_lists_a_field_that_declares_it() {
    let widget = "class Widget {\n    // mark\n    public int Value() { return 1; }\n}\n";
    let repo = repo(&[
        ("Widget.cs", widget),
        ("Holder.cs", "class Holder { public Widget Item; }\n"),
    ]);
    rhumbly(repo.path(), &["index"]).assert().success();
    write(
        repo.path(),
        "Widget.cs",
        widget.replace("// mark", "// marked"),
    );

    let impact = report(repo.path(), &[]);
    let changed = entries(&impact, "changed_symbols");
    assert!(
        changed
            .iter()
            .any(|symbol| symbol["name"] == "Widget" && symbol["kind"] == "modified")
    );
    let usages = entries(&impact, "type_usages");
    assert_eq!(usages.len(), 1);
    assert_eq!(usages[0]["name"], "Item");
    assert_eq!(usages[0]["qualified_name"], "Holder.Item");
    assert_eq!(usages[0]["path"], "Holder.cs");
    assert_eq!(usages[0]["value_type"], "Widget`0");
    assert_eq!(usages[0]["certainty"], "candidate");
    assert_eq!(usages[0]["changed_type"], "Widget");
    assert!(has_reason(&impact, "type_usages_not_expanded"));
}

fn has_reason(report: &Value, reason: &str) -> bool {
    entries(report, "uncertainty")
        .iter()
        .any(|entry| entry["reason"] == reason)
}

#[test]
fn signature_changes_and_added_or_deleted_symbols_keep_their_revisions() {
    let repo = repo(&[("change.rs", "fn deleted() {}\nfn change(value: u32) {}\n")]);
    write(
        repo.path(),
        "change.rs",
        "fn added() {}\nfn change(value: u64) {}\n",
    );
    let impact = report(repo.path(), &[]);
    let base = impact["base_revision"].as_str().expect("base revision");
    let expected = [
        ("added", "added", "worktree"),
        ("change", "modified", "worktree"),
        ("deleted", "deleted", base),
    ];
    let symbols = entries(&impact, "changed_symbols");
    assert_eq!(symbols.len(), expected.len());
    for (name, kind, revision) in expected {
        let symbol = symbols
            .iter()
            .find(|symbol| symbol["name"] == name)
            .expect("changed symbol");
        assert_eq!(symbol["kind"], kind);
        assert_eq!(symbol["provenance"]["revision"], revision);
    }
    assert!(has_reason(
        &impact,
        "deleted_symbols_have_no_current_callers_check"
    ));
}

#[test]
fn staged_rename_and_untracked_file_appear_but_secrets_stay_out_of_scope() {
    let repo = repo(&[
        ("before.rs", BEFORE),
        (".env", "EXCLUDED_BASE_FIXTURE"),
        (".gitignore", "ignored.rs\n"),
    ]);
    git(repo.path(), &["mv", "before.rs", "after.rs"]);
    write(repo.path(), "untracked.rs", "fn untracked() {}\n");
    write(repo.path(), ".env", "EXCLUDED_CURRENT_FIXTURE");
    write(repo.path(), "ignored.rs", "fn ignored() {}\n");

    let impact = report(repo.path(), &[]);
    let changed: Vec<_> = entries(&impact, "changed_files")
        .iter()
        .map(|file| {
            (
                file["path"].as_str().expect("path"),
                file["kind"].as_str().expect("kind"),
            )
        })
        .collect();
    assert_eq!(
        changed,
        [
            ("after.rs", "added"),
            ("before.rs", "deleted"),
            ("untracked.rs", "added")
        ]
    );
    let files = entries(&impact, "changed_files");
    let before = files
        .iter()
        .find(|file| file["path"] == "before.rs")
        .expect("deleted path");
    let after = files
        .iter()
        .find(|file| file["path"] == "after.rs")
        .expect("added path");
    assert_eq!(before["before"]["file_hash"], after["after"]["file_hash"]);
    assert!(!has_reason(&impact, "renames_not_detected"));
}

#[test]
fn identical_copies_keep_rename_uncertainty() {
    let repo = repo(&[("old.rs", "fn same() {}\n")]);
    let bytes = fs::read(repo.path().join("old.rs")).expect("read fixture");
    git(repo.path(), &["rm", "old.rs"]);
    write(repo.path(), "a.rs", &bytes);
    write(repo.path(), "b.rs", &bytes);

    let impact = report(repo.path(), &[]);
    assert!(has_reason(&impact, "renames_not_detected"));
}

#[test]
fn different_content_delete_and_add_is_not_a_same_hash_rename() {
    let repo = repo(&[("old.rs", "fn old() {}\n")]);
    git(repo.path(), &["rm", "old.rs"]);
    write(repo.path(), "new.rs", "fn newer() {}\n");

    let impact = report(repo.path(), &[]);
    assert!(!has_reason(&impact, "renames_not_detected"));
}

#[test]
fn binary_content_is_reported_without_symbols() {
    let repo = repo(&[("binary.rs", "\0baseline\0")]);
    write(repo.path(), "binary.rs", b"\x00\xff\x00");
    let impact = report(repo.path(), &[]);
    let files = entries(&impact, "changed_files");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["path"], "binary.rs");
    assert_eq!(files[0]["kind"], "modified");
    assert_eq!(files[0]["binary"], true);
    assert!(entries(&files[0], "hunks").is_empty());
    assert!(entries(&impact, "changed_symbols").is_empty());
}

#[test]
fn stale_file_is_extracted_from_current_bytes_and_strict_mode_refuses_it() {
    let repo = repo(&[("change.rs", BEFORE)]);
    rhumbly(repo.path(), &["index"]).assert().success();
    write(repo.path(), "change.rs", "fn replacement() {}\n");
    let impact = report(repo.path(), &[]);
    let symbols = entries(&impact, "changed_symbols");
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol["name"] == "replacement" && symbol["kind"] == "added")
    );
    assert!(has_reason(&impact, "stale_index"));

    rhumbly(repo.path(), &["impact", "--strict"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("fresh published index"));
}

#[test]
fn unresolvable_base_has_a_distinct_execution_error() {
    let repo = repo(&[("change.rs", BEFORE)]);
    rhumbly(repo.path(), &["impact", "--base", "missing-ref"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "could not resolve base as a Git commit",
        ));
}

#[test]
fn depth_one_reports_only_the_direct_caller() {
    let repo = repo(&[("change.rs", BEFORE), ("caller.rs", CALLERS)]);
    indexed_change(repo.path());
    let impact = report(repo.path(), &["--depth", "1"]);
    let dependents = entries(&impact, "dependents");
    assert_eq!(dependents.len(), 1);
    assert_eq!(dependents[0]["name"], "direct");
    assert!(entries(&impact, "tests").is_empty());

    rhumbly(repo.path(), &["impact", "--depth", "4"])
        .assert()
        .failure()
        .stdout(predicate::str::is_empty());
}

#[test]
fn limit_truncates_changed_files_in_deterministic_order() {
    let repo = repo(&[("change.rs", BEFORE)]);
    write(repo.path(), "z.rs", "fn z() {}\n");
    write(repo.path(), "a.rs", "fn a() {}\n");

    let impact = report(repo.path(), &["--limit", "1"]);
    let files = entries(&impact, "changed_files");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["path"], "a.rs");
    assert!(has_reason(&impact, "truncated"));
    assert_eq!(impact, report(repo.path(), &["--limit", "1"]));
}

#[test]
fn non_git_workspace_has_a_distinct_execution_error() {
    let directory = tempdir().expect("create workspace");
    rhumbly(directory.path(), &["impact"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("requires a Git worktree"));
}
