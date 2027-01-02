use super::*;

fn affected(repo: &Path, args: &[&str]) -> (Value, String) {
    let mut json = vec!["tests", "--affected", "--format", "json"];
    json.extend_from_slice(args);
    let result = rhumbly(repo, &json).assert().success();
    let report = serde_json::from_slice(&result.get_output().stdout).expect("affected tests");
    let mut compact = vec!["tests", "--affected"];
    compact.extend_from_slice(args);
    let result = rhumbly(repo, &compact).assert().success();
    let text = String::from_utf8(result.get_output().stdout.clone()).expect("text");
    (report, text)
}

/// Six ordinary callers and four tests that reach the change through one of them.
fn crowded() -> TempDir {
    let mut callers = String::new();
    for index in 0..6 {
        callers.push_str(&format!("fn ordinary{index}() {{ change(); }}\n"));
    }
    for index in 0..4 {
        callers.push_str(&format!("#[test]\nfn check{index}() {{ ordinary0(); }}\n"));
    }
    let repo = repo(&[("change.rs", BEFORE), ("caller.rs", &callers)]);
    indexed_change(repo.path());
    repo
}

#[test]
fn the_tests_limit_counts_tests_and_not_other_callers() {
    let repo = crowded();
    let (report, text) = affected(repo.path(), &["--depth", "2", "--limit", "4"]);
    assert_eq!(entries(&report, "tests").len(), 4, "{report}");
    assert!(!text.contains("showing"), "{text}");
    assert!(!has_reason(&report, "truncated"), "{report}");
    let (report, text) = affected(repo.path(), &["--depth", "2", "--limit", "3"]);
    assert_eq!(entries(&report, "tests").len(), 3, "{report}");
    assert!(
        text.starts_with("showing 3 of 4 tests; raise --limit"),
        "{text}"
    );
}

#[test]
fn ordinary_callers_do_not_crowd_tests_out_of_impact() {
    let repo = crowded();
    let impact = report(repo.path(), &["--depth", "2", "--limit", "6"]);
    assert_eq!(entries(&impact, "tests").len(), 3, "{impact}");
    assert_eq!(entries(&impact, "dependents").len(), 6, "{impact}");
}

#[test]
fn no_test_at_the_depth_says_so_and_suggests_a_deeper_search() {
    let repo = crowded();
    let (_, text) = affected(repo.path(), &[]);
    assert!(
        text.starts_with(
            "no tests found within --depth 1; deeper callers exist, raise --depth (at most 3)"
        ),
        "{text}"
    );
    assert!(!text.contains("showing"), "{text}");
}

#[test]
fn no_test_and_no_deeper_caller_suggests_nothing() {
    let repo = repo(&[
        ("change.rs", BEFORE),
        (
            "caller.rs",
            "fn direct() { change(); }\n#[test]\nfn other() {}\n",
        ),
    ]);
    indexed_change(repo.path());
    let (_, text) = affected(repo.path(), &[]);
    assert!(
        text.starts_with("no tests found within --depth 1\n"),
        "{text}"
    );
}

#[cfg(unix)]
fn with_link() -> TempDir {
    let repo = repo(&[("change.rs", BEFORE), ("AGENTS.md", "rules\n")]);
    std::os::unix::fs::symlink("AGENTS.md", repo.path().join("CLAUDE.md")).expect("link");
    git(repo.path(), &["add", "CLAUDE.md"]);
    git(repo.path(), &["commit", "-qm", "link"]);
    rhumbly(repo.path(), &["index"]).assert().success();
    repo
}

#[test]
#[cfg(unix)]
fn an_unchanged_tracked_symlink_is_no_change() {
    let repo = with_link();
    let (report, text) = affected(repo.path(), &[]);
    assert_eq!(report["recommendation"], "reported_tests", "{report}");
    assert!(text.starts_with("no changes to compare"), "{text}");
    let impact = self::report(repo.path(), &[]);
    assert!(entries(&impact, "changed_files").is_empty(), "{impact}");
}

#[test]
#[cfg(unix)]
fn a_changed_or_removed_tracked_symlink_is_reported() {
    for (target, kind) in [(Some("change.rs"), "modified"), (None, "deleted")] {
        let repo = with_link();
        let link = repo.path().join("CLAUDE.md");
        fs::remove_file(&link).expect("remove link");
        if let Some(target) = target {
            std::os::unix::fs::symlink(target, &link).expect("link");
        }
        let impact = report(repo.path(), &[]);
        let files = entries(&impact, "changed_files");
        assert_eq!(files.len(), 1, "{impact}");
        assert_eq!(files[0]["path"], "CLAUDE.md");
        assert_eq!(files[0]["kind"], kind);
        assert!(entries(&impact, "changed_symbols").is_empty(), "{impact}");
        assert_eq!(
            impact["test_recommendation"]["scope"],
            "full_suite_recommended"
        );
    }
}

#[test]
fn tracked_changes_come_before_untracked_files() {
    let repo = repo(&[("zeta.rs", "fn zeta() {}\n")]);
    write(repo.path(), "zeta.rs", "fn zeta() { }\n");
    for name in ["a.log", "b.log", "c.log", "d.log", "e.log"] {
        write(repo.path(), &format!(".scratch/{name}"), "noise\n");
    }
    write(repo.path(), "new.rs", "fn new_one() {}\n");
    rhumbly(repo.path(), &["index"]).assert().success();

    let impact = report(repo.path(), &[]);
    let files = entries(&impact, "changed_files");
    assert_eq!(files.len(), 7, "{impact}");
    assert_eq!(files[0]["path"], "zeta.rs");
    assert!(files[0].get("untracked").is_none(), "{impact}");
    assert_eq!(files[1]["path"], "new.rs");
    assert!(files[1..].iter().all(|file| file["untracked"] == true));

    let result = rhumbly(repo.path(), &["impact"]).assert().success();
    let text = String::from_utf8_lossy(&result.get_output().stdout).into_owned();
    let expected = "file modified zeta.rs\nuntracked files: 6\nfile added new.rs\n  \
                    .scratch/a.log, .scratch/b.log, .scratch/c.log, +2 more\n";
    assert!(text.contains(expected), "{text}");

    let limited = report(repo.path(), &["--limit", "2"]);
    assert_eq!(entries(&limited, "changed_files")[0]["path"], "zeta.rs");
    assert_eq!(entries(&limited, "changed_files")[1]["path"], "new.rs");
}

#[test]
#[cfg(unix)]
fn a_link_replaced_by_a_file_is_a_change_unless_git_checks_links_out_as_files() {
    let repo = with_link();
    let link = repo.path().join("CLAUDE.md");
    fs::remove_file(&link).expect("remove link");
    fs::write(&link, "AGENTS.md").expect("target as text");
    let impact = report(repo.path(), &[]);
    assert_eq!(entries(&impact, "changed_files")[0]["kind"], "modified");

    git(repo.path(), &["config", "core.symlinks", "false"]);
    let impact = report(repo.path(), &[]);
    assert!(entries(&impact, "changed_files").is_empty(), "{impact}");
}
