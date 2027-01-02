use super::StatusReport;
use crate::{IndexError, hashing};
use rhumbly_core::{Freshness, RelativePath, Revision};
use rhumbly_store::{FileRecord, FileState, GenerationId, PublishedGeneration};
use rhumbly_workspace::{WalkLimits, WalkedFile, Workspace, walk_until};
use std::{cmp::Ordering, path::Path};

const EXAMPLE_LIMIT: usize = 20;

/// Compares a pinned generation with the current eligible files in the caller's scope.
/// Returns no report on cancellation and whether enumeration covered the workspace.
pub fn compare_pinned(
    workspace: &Workspace,
    generation: &PublishedGeneration,
    files: &[FileRecord],
    scope: impl Fn(&RelativePath) -> bool,
    cancelled: impl Fn() -> bool,
) -> Result<Option<(StatusReport, bool)>, IndexError> {
    if cancelled() {
        return Ok(None);
    }
    let limits = WalkLimits::default();
    let Some(current) = walk_until(workspace, &limits, &cancelled)? else {
        return Ok(None);
    };
    let skipped = current.skipped;
    let complete = skipped.too_deep + skipped.unreadable + skipped.ignore_errors == 0;
    Ok(Changes::compare(
        &workspace.root,
        files,
        current.files,
        &limits,
        scope,
        cancelled,
    )?
    .map(|changes| {
        (
            changes.report(
                generation.id,
                workspace.revision.clone(),
                false,
                skipped.too_deep,
            ),
            complete,
        )
    }))
}

#[derive(Default)]
pub(super) struct Changes {
    added: Examples,
    modified: Examples,
    deleted: Examples,
    unstable: usize,
}

impl Changes {
    pub(super) fn compare(
        root: &Path,
        files: &[FileRecord],
        current: Vec<WalkedFile>,
        limits: &WalkLimits,
        scope: impl Fn(&RelativePath) -> bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<Self>, IndexError> {
        let mut changes = Self::default();
        let mut rehashed = 0_u64;
        let mut current = current.into_iter().peekable();
        for old in files {
            if cancelled() {
                return Ok(None);
            }
            if !scope(&old.path) {
                continue;
            }
            let ordering = |file: &WalkedFile| file.path.cmp(&old.path);
            while let Some(added) = current.next_if(|file| ordering(file) == Ordering::Less) {
                if cancelled() {
                    return Ok(None);
                }
                if scope(&added.path) {
                    changes.added.push(added.path);
                }
            }
            if let Some(now) = current.next_if(|file| ordering(file) == Ordering::Equal) {
                if old.file_state == FileState::Unstable {
                    changes.unstable += 1;
                    changes.modified.push(now.path);
                } else {
                    let (differs, bytes_read) = modified(root, old, &now, limits.max_file_bytes);
                    rehashed = rehashed.saturating_add(bytes_read);
                    if rehashed > limits.max_total_bytes {
                        return Err(IndexError::TotalBytesExceeded(limits.max_total_bytes));
                    }
                    if differs {
                        changes.modified.push(now.path);
                    }
                }
            } else {
                changes.deleted.push(old.path.clone());
            }
        }
        for added in current {
            if cancelled() {
                return Ok(None);
            }
            if scope(&added.path) {
                changes.added.push(added.path);
            }
        }
        Ok((!cancelled()).then_some(changes))
    }

    pub(super) fn report(
        self,
        generation: GenerationId,
        revision: Option<Revision>,
        revision_changed: bool,
        too_deep: usize,
    ) -> StatusReport {
        let freshness = if revision_changed
            || self.added.count + self.modified.count + self.deleted.count != 0
        {
            Freshness::Stale
        } else {
            Freshness::Fresh
        };
        StatusReport {
            freshness,
            reason: None,
            remedy: None,
            generation: Some(generation),
            revision,
            revision_changed,
            added: self.added.count,
            modified: self.modified.count,
            unstable: self.unstable,
            deleted: self.deleted.count,
            added_paths: self.added.paths,
            modified_paths: self.modified.paths,
            deleted_paths: self.deleted.paths,
            too_deep,
            coverage: None,
        }
    }
}

#[derive(Default)]
struct Examples {
    count: usize,
    paths: Vec<RelativePath>,
}

impl Examples {
    fn push(&mut self, path: RelativePath) {
        self.count += 1;
        if self.paths.len() < EXAMPLE_LIMIT {
            self.paths.push(path);
        }
    }
}

/// Returns whether the file differs from its record and how many bytes were rehashed.
fn modified(root: &Path, stored: &FileRecord, now: &WalkedFile, max_bytes: u64) -> (bool, u64) {
    if (stored.size, stored.mtime_ns) == (now.size, now.mtime_ns) {
        return (false, 0);
    }
    let was_oversized = stored.file_state == FileState::Oversized;
    if now.oversized || was_oversized {
        return (
            (now.oversized && was_oversized) || stored.size != now.size,
            0,
        );
    }
    match hashing::observe(root, &now.path, max_bytes) {
        Ok(Some(after)) if after.hash.is_none() => {
            (after.changed || stored.size != after.size, after.bytes_read)
        }
        Ok(Some(after)) => (
            after.changed || stored.content_hash != after.hash,
            after.bytes_read,
        ),
        Ok(None) | Err(_) => (true, 0),
    }
}
