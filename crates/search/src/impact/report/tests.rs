#![allow(clippy::expect_used)]

use super::{Change, FileChange, ImpactReport, Uncertainty, rename_gap};
use rhumbly_core::{ByteRange, ContentHash, RelativePath, Revision};

fn hashed(kind: Change, name: &str, hash_byte: u8) -> FileChange {
    let evidence = super::Evidence::new(
        "rev",
        ContentHash::new([hash_byte; 32]),
        ByteRange::new(0, 1).expect("range"),
        "rhumbly.git-blob/1",
    );
    let (before, after) = match kind {
        Change::Deleted => (Some(evidence), None),
        Change::Added => (None, Some(evidence)),
        Change::Modified | Change::Unreadable | Change::Unsupported => (None, None),
    };
    FileChange {
        path: RelativePath::new(name).expect("path"),
        kind,
        before,
        after,
        binary: false,
        hunks: Vec::new(),
        untracked: false,
    }
}

fn unhashed(kind: Change, name: &str) -> FileChange {
    FileChange {
        path: RelativePath::new(name).expect("path"),
        kind,
        before: None,
        after: None,
        binary: false,
        hunks: Vec::new(),
        untracked: false,
    }
}

fn empty_report() -> ImpactReport {
    ImpactReport::new(Revision::new("a".repeat(40)).expect("revision"), 1_000_000).expect("report")
}

fn has_rename_note(report: &ImpactReport) -> bool {
    report
        .uncertainty
        .iter()
        .any(|item| item.reason == "renames_not_detected")
}

#[test]
fn unchanged_reason_requires_a_finished_comparison_of_every_tracked_file() {
    let mut report = empty_report();
    report.truncate("partial_index_coverage");
    assert_eq!(report.unchanged_reason(), Some(super::NO_CHANGES));

    report.mark_uncompared();
    assert_eq!(report.unchanged_reason(), Some(super::FILES_NOT_COMPARED));

    let mut truncated = empty_report();
    truncated.truncate("file_size");
    assert_eq!(truncated.unchanged_reason(), None);

    let mut interrupted = empty_report();
    interrupted.mark_file_set_partial();
    assert_eq!(interrupted.unchanged_reason(), None);
}

#[test]
fn a_unique_same_hash_pair_is_not_a_gap() {
    let files = [
        hashed(Change::Deleted, "old.rs", 1),
        hashed(Change::Added, "new.rs", 1),
        hashed(Change::Added, "other.rs", 2),
    ];
    assert!(!rename_gap(&files, false));
}

#[test]
fn an_ambiguous_hash_or_a_missing_hash_is_a_gap() {
    let ambiguous = [
        hashed(Change::Deleted, "old.rs", 1),
        hashed(Change::Added, "a.rs", 1),
        hashed(Change::Added, "b.rs", 1),
    ];
    assert!(rename_gap(&ambiguous, false));
    let missing = [
        unhashed(Change::Deleted, "old.rs"),
        hashed(Change::Added, "new.rs", 1),
    ];
    assert!(rename_gap(&missing, false));
    assert!(!rename_gap(&[unhashed(Change::Deleted, "old.rs")], false));
    assert!(rename_gap(
        &[
            unhashed(Change::Unreadable, "old.rs"),
            hashed(Change::Added, "new.rs", 1),
        ],
        false
    ));
    assert!(!rename_gap(
        &[unhashed(Change::Unreadable, "old.rs")],
        false
    ));
    assert!(rename_gap(&[hashed(Change::Deleted, "old.rs", 1)], true));
}

#[test]
fn different_content_is_not_a_same_hash_pair() {
    let files = [
        hashed(Change::Deleted, "old.rs", 1),
        hashed(Change::Added, "new.rs", 2),
    ];
    assert!(!rename_gap(&files, false));
}

#[test]
fn finish_omits_the_note_for_a_unique_pair_and_keeps_it_when_a_side_is_dropped() {
    let mut report = empty_report();
    report
        .changed_files
        .push(hashed(Change::Deleted, "old.rs", 1));
    report
        .changed_files
        .push(hashed(Change::Added, "new.rs", 1));
    let finished = report.finish().expect("finish");
    assert!(!has_rename_note(&finished));

    let mut tight = empty_report();
    tight
        .changed_files
        .push(hashed(Change::Deleted, "old.rs", 1));
    tight.changed_files.push(hashed(Change::Added, "new.rs", 1));
    tight.budget = serde_json::to_vec(&tight).expect("size").len();
    let finished = tight.finish().expect("finish");
    assert!(has_rename_note(&finished));
    assert!(finished.uncertainty.iter().any(|item| {
        item == &Uncertainty {
            reason: "truncated",
            detail: Some("budget"),
        }
    }));
}

#[test]
fn a_caller_timeout_keeps_a_reported_same_hash_pair() {
    let mut report = empty_report();
    report.truncate("query_timeout");
    report
        .changed_files
        .push(hashed(Change::Deleted, "old.rs", 1));
    report
        .changed_files
        .push(hashed(Change::Added, "new.rs", 1));
    let finished = report.finish().expect("finish");
    assert!(!has_rename_note(&finished));

    let mut stopped = empty_report();
    stopped.mark_file_set_partial();
    stopped
        .changed_files
        .push(hashed(Change::Deleted, "old.rs", 1));
    stopped
        .changed_files
        .push(hashed(Change::Added, "new.rs", 1));
    let finished = stopped.finish().expect("finish");
    assert!(has_rename_note(&finished));
}

#[test]
fn an_incomplete_file_set_keeps_the_note_for_a_unique_pair() {
    let mut report = empty_report();
    report.uncertainty.insert(Uncertainty {
        reason: "truncated",
        detail: Some("changed_files_limit"),
    });
    report
        .changed_files
        .push(hashed(Change::Deleted, "old.rs", 1));
    report
        .changed_files
        .push(hashed(Change::Added, "new.rs", 1));
    let finished = report.finish().expect("finish");
    assert!(has_rename_note(&finished));
}
