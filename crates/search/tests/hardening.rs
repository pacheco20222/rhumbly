#![allow(clippy::expect_used)]

mod common;

use common::{indexed, request, run};
use rhumbly_core::Freshness;
use rhumbly_search::{MAX_PATTERN_BYTES, SearchError, SearchMode, search};
use std::fs;

fn invalid_message(workspace: &std::path::Path, pattern: &str) -> String {
    let error = search(workspace, &request(pattern, SearchMode::Regex)).expect_err("rejected");
    assert!(matches!(error, SearchError::InvalidPattern(_)));
    std::error::Error::source(&error)
        .expect("source")
        .to_string()
}

#[test]
fn overlong_newline_and_huge_regexes_are_rejected() {
    let workspace = indexed(&[("a.txt", b"foo\nbar\n")]);
    let long = "a".repeat(MAX_PATTERN_BYTES + 1);
    assert!(matches!(
        search(workspace.path(), &request(&long, SearchMode::Literal)),
        Err(SearchError::PatternTooLong)
    ));

    let newline = invalid_message(workspace.path(), r"foo\nbar");
    assert!(newline.contains("not allowed"), "{newline}");
    invalid_message(workspace.path(), r"((a{100}){100}){100}");
}

#[test]
fn closing_the_budget_stops_reading_further_files() {
    let workspace = indexed(&[
        ("a.txt", b"needle\nneedle\n"),
        ("b.txt", b"needle\n"),
        ("c.txt", b"needle\n"),
    ]);
    let mut query = request("needle", SearchMode::Literal);
    query.limit = 1;

    let report = run(workspace.path(), &query);

    assert_eq!(report.hits.len(), 1);
    assert_eq!(report.coverage.examined_files, 1);
    assert_eq!(report.coverage.unexamined_files, 2);
    assert_eq!(report.truncation.omitted_results, 1);
    assert!(report.truncation.omitted_is_lower_bound);
}

#[test]
fn stale_path_candidates_are_excluded_and_strict_refuses() {
    let workspace = indexed(&[("keep.rs", b"x\n"), ("edit.rs", b"x\n")]);
    fs::write(workspace.path().join("edit.rs"), b"changed longer\n").expect("edit");
    fs::remove_file(workspace.path().join("keep.rs")).expect("remove");
    fs::write(workspace.path().join("keep.rs"), b"y").expect("recreate");

    let mut query = request(".rs", SearchMode::Path);
    let report = run(workspace.path(), &query);
    assert_eq!(report.freshness, Freshness::Stale);
    assert_eq!(report.skipped.stale_files, 2);
    assert!(report.hits.is_empty());

    query.strict = true;
    assert!(matches!(
        search(workspace.path(), &query),
        Err(SearchError::Stale(2))
    ));
}

#[cfg(unix)]
#[test]
fn path_search_excludes_files_under_a_parent_replaced_with_a_symlink() {
    let workspace = indexed(&[("src/source.rs", b"indexed\n")]);
    let outside = tempfile::tempdir_in(workspace.path().parent().expect("workspace parent"))
        .expect("create outside directory on the same filesystem");
    let parent = workspace.path().join("src");
    let outside_parent = outside.path().join("src");
    // Rename preserves the candidate's size and mtime.
    fs::rename(&parent, &outside_parent).expect("move indexed source directory");
    std::os::unix::fs::symlink(outside_parent, &parent).expect("replace parent with symlink");

    let mut query = request("source.rs", SearchMode::Path);
    let report = run(workspace.path(), &query);

    assert_eq!(report.freshness, Freshness::Stale);
    assert_eq!(report.skipped.stale_files, 1);
    assert!(report.hits.is_empty());

    query.strict = true;
    assert!(matches!(
        search(workspace.path(), &query),
        Err(SearchError::Stale(1))
    ));
}

#[test]
fn crlf_lines_and_a_final_line_without_newline_keep_exact_ranges() {
    let body: &[u8] = b"one\r\ntwo needle\r\nlast needle";
    let workspace = indexed(&[("a.txt", body)]);

    let report = run(workspace.path(), &request("needle", SearchMode::Literal));

    assert_eq!(report.hits.len(), 2);
    for hit in &report.hits {
        let range = hit.byte_range.expect("range");
        let (start, end) = (
            usize::try_from(range.start()).expect("start"),
            usize::try_from(range.end()).expect("end"),
        );
        assert_eq!(&body[start..end], b"needle");
        assert!(!hit.snippet.as_ref().expect("snippet").text.ends_with('\r'));
    }
    assert_eq!(report.hits[1].line, Some(3));
}

#[test]
fn matches_inside_a_multibyte_character_are_skipped_and_counted() {
    let workspace = indexed(&[("a.txt", "caf\u{e9}\n".as_bytes())]);

    let report = search(workspace.path(), &request(r"(?-u:\xA9)", SearchMode::Regex));

    match report {
        Ok(report) => {
            assert!(report.hits.is_empty());
            assert_eq!(report.skipped.non_utf8_matches, 1);
        }
        Err(error) => unreachable!("unexpected {error}"),
    }
}

#[test]
fn an_expired_freshness_check_cannot_report_fresh_or_pass_strict() {
    let workspace = indexed(&[("a.txt", b"needle\n")]);
    let mut query = request("needle", SearchMode::Literal);
    query.timeout = std::time::Duration::ZERO;

    let report = run(workspace.path(), &query);
    assert_eq!(report.freshness, Freshness::Partial);
    assert!(
        report
            .worktree_notice
            .is_some_and(|notice| notice.contains("freshness check was incomplete"))
    );

    query.strict = true;
    assert!(matches!(
        search(workspace.path(), &query),
        Err(SearchError::FreshnessUnverified)
    ));
}
