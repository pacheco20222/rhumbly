use crate::common::indexed;
use crate::support::{callees, callers, query_report};
use rhumbly_core::{Certainty, Freshness, Language};
use rhumbly_index::{WalkLimits, index};
use rhumbly_search::{
    DEFAULT_BUDGET_BYTES, DEFAULT_TIMEOUT,
    calls::{
        CallQuery, CallResults,
        architecture::{ArchitectureRequest, architecture},
    },
    impact::{ImpactRequest, impact},
};
use rusqlite::Connection;
use std::{fs, path::Path, process, time::Duration};
use tempfile::tempdir;

#[test]
fn stale_target_file_excludes_target_without_falling_back_to_other_definitions() {
    let workspace = indexed(&[
        ("x.ts", b"export function f(): number { return 1; }\n"),
        ("other.ts", b"export function f(): number { return 2; }\n"),
        (
            "a.ts",
            b"import { f } from './x';\nexport function run() { return f(); }\n",
        ),
    ]);
    fs::write(
        workspace.path().join("x.ts"),
        "export function f(): number { return 99; }\n",
    )
    .expect("mutate x.ts on disk");

    let report = query_report(workspace.path(), "run", CallQuery::Callees, None);
    assert_eq!(report.freshness, Freshness::Stale);
    let calls = callees(&report.results);
    assert_eq!(calls.len(), 1);
    assert!(
        calls[0].targets.is_empty(),
        "stale target must not be listed"
    );
    assert_eq!(calls[0].targets_excluded_stale, 1);
    assert_eq!(calls[0].targets_excluded_narrowing, 1);

    let incoming = query_report(workspace.path(), "f", CallQuery::Callers { depth: 1 }, None);
    let links: Vec<_> = callers(&incoming.results)
        .iter()
        .flat_map(|group| &group.links)
        .collect();
    assert!(
        links.is_empty(),
        "call to stale x.ts::f must not fall back to other.ts::f, got {} links",
        links.len()
    );
}

#[test]
fn pre_stage1_index_rows_stay_name_matches() {
    let workspace = indexed(&[
        ("x.ts", b"export function f(): number { return 1; }\n"),
        ("other.ts", b"export function f(): number { return 2; }\n"),
        (
            "a.ts",
            b"import { f } from './x';\nexport function run() { return f(); }\n",
        ),
    ]);
    let db_path = workspace.path().join(".rhumbly/index.sqlite");
    let db = Connection::open(&db_path).expect("open index");
    db.execute_batch(
        "DELETE FROM import_name;
         UPDATE extraction SET import_names_complete = 0;
         UPDATE reference SET import_ordinal = NULL;",
    )
    .expect("clear stage 1 data");
    drop(db);
    let _store = rhumbly_store::Store::open(&db_path).expect("reopen WAL sidecars");

    let report = query_report(workspace.path(), "run", CallQuery::Callees, None);
    let calls = callees(&report.results);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].targets.len(), 2);
    assert!(
        calls[0]
            .targets
            .iter()
            .all(|t| t.certainty == Certainty::Candidate && t.resolution == "name_match")
    );
}

#[test]
fn depth_two_lang_path_and_architecture_use_imported_links() {
    let workspace = indexed(&[
        (
            "mod_a/leaf.ts",
            b"export function f(): number { return 1; }\n",
        ),
        (
            "mod_a/mid.ts",
            b"import { f } from './leaf';\nexport function mid(): number { return f(); }\n",
        ),
        (
            "mod_a/top.ts",
            b"import { mid } from './mid';\nexport function top(): number { return mid(); }\n",
        ),
        (
            "mod_b/other.ts",
            b"export function f(): number { return 2; }\n",
        ),
        ("mod_b/other.js", b"export function f() { return 3; }\n"),
    ]);

    let callers_report = query_report(
        workspace.path(),
        "f",
        CallQuery::Callers { depth: 2 },
        Some(Language::TypeScript),
    );
    let links: Vec<_> = callers(&callers_report.results)
        .iter()
        .flat_map(|group| &group.links)
        .collect();
    assert_eq!(links.len(), 2);
    assert!(
        links
            .iter()
            .all(|l| l.target.certainty == Certainty::Inferred && l.target.resolution == "imported")
    );
    assert!(
        links
            .iter()
            .any(|l| l.depth == 2 && l.site.path.as_str() == "mod_a/top.ts")
    );

    let path_report = query_report(
        workspace.path(),
        "top",
        CallQuery::Path {
            to: "f".to_owned(),
            max_depth: 5,
        },
        Some(Language::TypeScript),
    );
    let CallResults::Path(path) = path_report.results else {
        unreachable!("expected path result");
    };
    let path = path.expect("expected call path top -> mid -> f");
    assert_eq!(path.steps.len(), 2);
    assert!(
        path.steps
            .iter()
            .all(|step| step.target.resolution == "imported"
                && step.target.certainty == Certainty::Inferred)
    );
    assert_eq!(
        path.steps[1].target.definition.path.as_str(),
        "mod_a/leaf.ts"
    );

    let arch = architecture(
        workspace.path(),
        &ArchitectureRequest {
            limit: 50,
            strict: false,
            rev: None,
            timeout: Duration::from_secs(10),
        },
    )
    .expect("architecture");
    assert!(
        arch.edges.is_empty(),
        "expected no false cross-module edge to mod_b, got {} edges",
        arch.edges.len()
    );
}

#[test]
fn impact_uses_imported_links_for_dependents() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    git(root, &["init", "-q"]);
    write(root, "x.ts", "export function f(): number { return 1; }\n");
    write(
        root,
        "other.ts",
        "export function f(): number { return 2; }\n",
    );
    write(
        root,
        "a.ts",
        "import { f } from './x';\nexport function run() { return f(); }\n",
    );
    write(
        root,
        "b.ts",
        "import { f } from './other';\nexport function otherRun() { return f(); }\n",
    );
    git(root, &["add", "--all"]);
    git(root, &["commit", "-qm", "base"]);

    write(root, "x.ts", "export function f(): number { return 10; }\n");
    index(root, &WalkLimits::default()).expect("index");

    let report = impact(
        root,
        &ImpactRequest {
            base: "HEAD".to_owned(),
            depth: 2,
            limit: 50,
            budget_bytes: DEFAULT_BUDGET_BYTES,
            strict: false,
            timeout: DEFAULT_TIMEOUT,
        },
    )
    .expect("impact");

    let paths: Vec<&str> = report
        .dependents
        .iter()
        .map(|dep| dep.path.as_str())
        .collect();
    assert_eq!(paths, vec!["a.ts"]);
    assert_eq!(report.dependents[0].certainty, Certainty::Inferred);
}

fn write(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    fs::create_dir_all(full.parent().expect("parent")).expect("mkdir");
    fs::write(full, content).expect("write");
}

fn git(root: &Path, args: &[&str]) {
    let status = process::Command::new("git")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(root)
        .env("GIT_AUTHOR_NAME", "Rhumbly")
        .env("GIT_AUTHOR_EMAIL", "rhumbly@example.test")
        .env("GIT_COMMITTER_NAME", "Rhumbly")
        .env("GIT_COMMITTER_EMAIL", "rhumbly@example.test")
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?} failed");
}
