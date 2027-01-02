//! Which parts of the changed-file set a report can vouch for.

use super::{Change, Evidence, FileChange, Uncertainty};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn added_or_deleted(files: &[FileChange]) -> usize {
    files
        .iter()
        .filter(|file| matches!(file.kind, Change::Added | Change::Deleted))
        .count()
}

/// A same-hash rename is the deleted path and the added path that share one content hash.
/// The pair cannot be reported when the file set is incomplete, a hash is ambiguous, a path
/// has no hash while the other side still has a candidate, or two unreadable paths remain.
pub(super) fn rename_gap(files: &[FileChange], incomplete: bool) -> bool {
    if incomplete {
        return true;
    }
    let mut added = BTreeMap::<&str, u32>::new();
    let mut deleted = BTreeMap::<&str, u32>::new();
    let mut added_unhashed = false;
    let mut deleted_unhashed = false;
    let mut added_any = false;
    let mut deleted_any = false;
    let mut opaque = 0u32;
    for file in files {
        match file.kind {
            Change::Added => {
                added_any = true;
                count_hash(file.after.as_ref(), &mut added, &mut added_unhashed);
            }
            Change::Deleted => {
                deleted_any = true;
                count_hash(file.before.as_ref(), &mut deleted, &mut deleted_unhashed);
            }
            Change::Unreadable | Change::Unsupported => opaque += 1,
            Change::Modified => {}
        }
    }
    if (added_unhashed && deleted_any) || (deleted_unhashed && added_any) {
        return true;
    }
    if opaque > 0 && (added_any || deleted_any || opaque > 1) {
        return true;
    }
    added.iter().any(|(hash, &count)| {
        deleted
            .get(hash)
            .is_some_and(|&other| count != 1 || other != 1)
    })
}

fn count_hash<'a>(
    evidence: Option<&'a Evidence>,
    counts: &mut BTreeMap<&'a str, u32>,
    unhashed: &mut bool,
) {
    match evidence {
        Some(evidence) => *counts.entry(evidence.file_hash.as_str()).or_default() += 1,
        None => *unhashed = true,
    }
}

pub(super) fn file_set_incomplete(uncertainty: &BTreeSet<Uncertainty>) -> bool {
    uncertainty
        .iter()
        .any(|item| item.reason == "truncated" && item.detail.is_some_and(incomplete_file_detail))
}

fn incomplete_file_detail(detail: &str) -> bool {
    matches!(
        detail,
        "impact_evidence_cap"
            | "base_path_bytes"
            | "base_path_length"
            | "base_tree_size"
            | "changed_files_limit"
            | "duplicate_tree_entry"
            | "file_size"
            | "incomplete_walk"
            | "invalid_base_tree"
            | "total_read_bytes"
            | "unsupported_path"
            | "walk_depth"
    )
}
