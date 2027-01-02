#![allow(clippy::expect_used)]

mod common;

use common::{indexed, request, run};
use rhumbly_core::{ContentHash, Freshness};
use rhumbly_search::{HitKind, SearchError, SearchMode, TruncationReason, search};
use std::fs;

#[test]
fn literal_hit_has_absolute_byte_range_line_and_stored_hash() {
    let body: &[u8] = b"first\nsecond line\nthird needle here\n";
    let workspace = indexed(&[("src/a.rs", body)]);

    let report = run(workspace.path(), &request("needle", SearchMode::Literal));

    assert_eq!(report.hits.len(), 1);
    let hit = &report.hits[0];
    let range = hit.byte_range.expect("byte range");
    let start = usize::try_from(range.start()).expect("start");
    let end = usize::try_from(range.end()).expect("end");
    assert_eq!(&body[start..end], b"needle");
    assert_eq!((hit.line, hit.column), (Some(3), Some(7)));
    assert_eq!(
        hit.snippet.as_ref().expect("snippet").text,
        "third needle here"
    );
    let stored: ContentHash = blake3::hash(body).as_bytes().to_owned().into();
    assert_eq!(hit.provenance.file_hash, Some(stored));
    assert_eq!(hit.provenance.extractor, "rhumbly.lexical/1");
    assert_eq!(report.freshness, Freshness::Fresh);
}

#[test]
fn multiple_matches_on_a_line_are_ordered_by_path_then_offset() {
    let workspace = indexed(&[("b.txt", b"ab ab\n"), ("a.txt", b"x\nab\n")]);

    let report = run(workspace.path(), &request("ab", SearchMode::Literal));

    let found: Vec<_> = report
        .hits
        .iter()
        .map(|hit| (hit.path.as_str(), hit.byte_range.expect("range").start()))
        .collect();
    assert_eq!(found, [("a.txt", 2), ("b.txt", 0), ("b.txt", 3)]);
}

#[test]
fn regex_mode_matches_and_invalid_regex_errors_but_literal_escapes() {
    let workspace = indexed(&[("a.txt", b"fn run_one() {}\na(b\n")]);

    let report = run(workspace.path(), &request(r"fn \w+_one", SearchMode::Regex));
    assert_eq!(report.hits.len(), 1);
    let invalid = search(workspace.path(), &request("a(b", SearchMode::Regex));
    assert!(matches!(invalid, Err(SearchError::InvalidPattern(_))));
    let literal = run(workspace.path(), &request("a(b", SearchMode::Literal));
    assert_eq!(literal.hits.len(), 1);
}

#[test]
fn ignore_case_applies_to_content_and_paths() {
    let workspace = indexed(&[("Docs/README.md", b"Hello World\n")]);
    let mut query = request("hello", SearchMode::Literal);
    assert!(run(workspace.path(), &query).hits.is_empty());
    query.ignore_case = true;
    assert_eq!(run(workspace.path(), &query).hits.len(), 1);

    let mut query = request("readme", SearchMode::Path);
    assert!(run(workspace.path(), &query).hits.is_empty());
    query.ignore_case = true;
    assert_eq!(run(workspace.path(), &query).hits.len(), 1);
}

#[test]
fn auto_lists_path_hits_first_with_exact_basename_then_shorter_paths() {
    let workspace = indexed(&[
        ("deep/dir/main.rs", b"x\n"),
        ("main.rs", b"x\n"),
        ("src/main.rs.bak", b"x\n"),
        ("notes.txt", b"mention of main.rs\n"),
    ]);

    let report = run(workspace.path(), &request("main.rs", SearchMode::Auto));

    let found: Vec<_> = report
        .hits
        .iter()
        .map(|hit| (hit.kind, hit.path.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            (HitKind::Path, "main.rs"),
            (HitKind::Path, "deep/dir/main.rs"),
            (HitKind::Path, "src/main.rs.bak"),
            (HitKind::Content, "notes.txt"),
        ]
    );
    assert_eq!(report.hits[0].provenance.extractor, "rhumbly.path/1");
    assert!(report.hits[0].byte_range.is_none());
}

#[test]
fn auto_never_interprets_regex() {
    let workspace = indexed(&[("a.txt", b"abc\na.c\n")]);
    let report = run(workspace.path(), &request("a.c", SearchMode::Auto));
    assert_eq!(report.hits.len(), 1);
    assert_eq!(report.hits[0].line, Some(2));
}

#[test]
fn edited_file_is_stale_excluded_and_strict_refuses() {
    let workspace = indexed(&[("a.txt", b"needle\n"), ("b.txt", b"needle\n")]);
    fs::write(workspace.path().join("a.txt"), b"needle edited\n").expect("edit");

    let report = run(workspace.path(), &request("needle", SearchMode::Literal));
    assert_eq!(report.freshness, Freshness::Stale);
    assert_eq!(report.skipped.stale_files, 1);
    assert_eq!(report.skipped.stale_paths[0].as_str(), "a.txt");
    assert_eq!(report.hits.len(), 1);
    assert_eq!(report.hits[0].path.as_str(), "b.txt");

    let mut strict = request("needle", SearchMode::Literal);
    strict.strict = true;
    assert!(matches!(
        search(workspace.path(), &strict),
        Err(SearchError::Stale(1))
    ));
}

#[test]
fn binary_files_and_non_utf8_matches_are_skipped_and_counted() {
    let workspace = indexed(&[
        ("bin.dat", b"needle\0more"),
        ("latin.txt", b"caf\xe9 needle\nplain needle\n"),
    ]);

    let report = run(workspace.path(), &request("needle", SearchMode::Literal));

    assert_eq!(report.skipped.binary_files, 1);
    assert_eq!(report.skipped.non_utf8_matches, 1);
    let found: Vec<_> = report
        .hits
        .iter()
        .map(|hit| (hit.path.as_str(), hit.line))
        .collect();
    assert_eq!(found, [("latin.txt", Some(2))]);
}

#[test]
fn budget_and_limit_truncate_in_order_without_exceeding_the_budget() {
    let workspace = indexed(&[("a.txt", b"x\nx\nx\nx\n")]);

    let mut query = request("x", SearchMode::Literal);
    let first = &run(workspace.path(), &query).hits[0];
    query.budget_bytes = 2 * rhumbly_search::result_cost(query.format, first) + 10;
    let report = run(workspace.path(), &query);
    assert_eq!(report.hits.len(), 2);
    assert_eq!(report.truncation.reason, Some(TruncationReason::Budget));
    assert_eq!(report.truncation.omitted_results, 2);
    assert!(report.budget_used <= query.budget_bytes);

    let mut query = request("x", SearchMode::Literal);
    query.limit = 3;
    let report = run(workspace.path(), &query);
    assert_eq!(report.hits.len(), 3);
    assert_eq!(report.truncation.reason, Some(TruncationReason::Limit));
    assert_eq!(report.truncation.omitted_results, 1);
}

#[test]
fn long_lines_are_capped_around_the_match_on_char_boundaries() {
    let line = format!("{}needle{}\n", "é".repeat(500), "ü".repeat(500));
    let workspace = indexed(&[("a.txt", line.as_bytes())]);

    let report = run(workspace.path(), &request("needle", SearchMode::Literal));

    let snippet = report.hits[0].snippet.as_ref().expect("snippet");
    assert!(snippet.truncated);
    assert!(snippet.text.len() <= 400);
    assert!(snippet.text.contains("needle"));
}

#[test]
fn missing_index_and_bad_requests_are_errors() {
    let empty = tempfile::tempdir().expect("workspace");
    assert!(matches!(
        search(empty.path(), &request("x", SearchMode::Literal)),
        Err(SearchError::NoPublishedIndex)
    ));
    assert!(matches!(
        search(empty.path(), &request("", SearchMode::Literal)),
        Err(SearchError::EmptyPattern)
    ));
    let mut query = request("x", SearchMode::Literal);
    query.limit = 10_001;
    assert!(matches!(
        search(empty.path(), &query),
        Err(SearchError::LimitOutOfRange)
    ));
}

#[test]
fn search_leaves_the_index_directory_untouched() {
    let workspace = indexed(&[("a.txt", b"needle\n")]);
    let snapshot = |root: &std::path::Path| {
        let mut entries: Vec<_> = fs::read_dir(root.join(".rhumbly"))
            .expect("index dir")
            .map(|entry| {
                let entry = entry.expect("entry");
                let metadata = entry.metadata().expect("metadata");
                (
                    entry.file_name(),
                    metadata.len(),
                    metadata.modified().expect("mtime"),
                )
            })
            .collect();
        entries.sort();
        entries
    };
    let before = snapshot(workspace.path());

    run(workspace.path(), &request("needle", SearchMode::Auto));

    assert_eq!(snapshot(workspace.path()), before);
}

#[test]
fn non_ast_modes_apply_repository_path_globs() {
    let workspace = indexed(&[
        ("src/nested/inside.cs", b"// needle\n"),
        ("src/nested/outside.php", b"<?php // needle\n"),
        ("tests/outside.cs", b"// needle\n"),
    ]);

    for mode in [
        SearchMode::Auto,
        SearchMode::Literal,
        SearchMode::Regex,
        SearchMode::Path,
    ] {
        let pattern = if mode == SearchMode::Path {
            ".cs"
        } else {
            "needle"
        };
        let mut query = request(pattern, mode);
        query.path = Some("src/**/*.cs".into());
        let report = run(workspace.path(), &query);
        let paths: Vec<_> = report.hits.iter().map(|hit| hit.path.as_str()).collect();
        assert_eq!(paths, ["src/nested/inside.cs"], "{mode:?}");
    }
}
