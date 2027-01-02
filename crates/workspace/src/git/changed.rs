//! Working-tree file comparison against a Git commit, for `diagnostics --changed --base`.

use super::{
    BaseTree, BlobId, GitReadError, Workspace, WorktreeComparer, WorktreeContent,
    open_regular_file,
    status::{IndexedFile, MAX_STATUS_HASH_BYTES, read_index_paths},
};
use crate::{WalkLimits, WalkedFile};
use rhumbly_core::{RelativePath, Revision};
use std::{collections::BTreeSet, fs::File, io::Read};

/// Eligible worktree paths that differ from a base commit.
#[derive(Debug)]
pub struct ChangedFiles {
    /// The resolved base commit.
    pub base_revision: Revision,
    /// Changed or added worktree paths, capped at `max_paths`.
    pub paths: BTreeSet<RelativePath>,
    /// Whether the comparison or output path list was truncated.
    pub truncated: bool,
}

/// Lists walked worktree files that differ from `base`, including untracked files.
///
/// Reuses [`BaseTree::resolve`] so `--base` obeys the same revision validation as `impact --base`.
pub fn changed_since(
    workspace: &Workspace,
    base: &str,
    max_paths: usize,
) -> Result<ChangedFiles, GitReadError> {
    let limits = WalkLimits::default();
    let repository =
        gix::discover(&workspace.root).map_err(|source| crate::WorkspaceError::Git {
            path: workspace.root.clone(),
            source,
        })?;
    let tree = BaseTree::resolve(workspace, base)?;
    let mut base_files = tree
        .files(&limits, || false)?
        .ok_or(GitReadError::Interrupted)?;
    let walked = tree
        .worktree_files(workspace, &limits, &mut base_files, || false)?
        .ok_or(GitReadError::Interrupted)?;
    let indexed = read_index_paths(&repository).unwrap_or_default();
    let mut comparer = WorktreeComparer::new(&repository);
    let mut hashed_bytes = 0_u64;
    let mut changed = BTreeSet::new();

    for file in &walked.files {
        let Some(&base_id) = base_files.blobs.get(&file.path) else {
            changed.insert(file.path.clone());
            continue;
        };
        if differs_from_base(
            workspace,
            file,
            base_id,
            indexed.get(&file.path),
            &limits,
            &mut hashed_bytes,
            &mut comparer,
        )? {
            changed.insert(file.path.clone());
        }
    }

    let truncated = base_files.incomplete
        || walked.skipped.unreadable > 0
        || walked.skipped.too_deep > 0
        || changed.len() > max_paths;
    Ok(ChangedFiles {
        base_revision: tree.revision,
        paths: changed.into_iter().take(max_paths).collect(),
        truncated,
    })
}

fn differs_from_base(
    workspace: &Workspace,
    file: &WalkedFile,
    base_id: BlobId,
    indexed: Option<&IndexedFile>,
    limits: &WalkLimits,
    hashed_bytes: &mut u64,
    comparer: &mut WorktreeComparer<'_>,
) -> Result<bool, GitReadError> {
    let opened: Option<File> = open_regular_file(&workspace.root, &file.path)
        .ok()
        .flatten();
    if let (Some(entry), Some(handle)) = (indexed, opened.as_ref())
        && entry.is_untouched(handle)
    {
        return Ok(entry.id != base_id);
    }
    let Some(handle) = opened else {
        return Ok(true);
    };
    if file.oversized || hashed_bytes.saturating_add(file.size) > MAX_STATUS_HASH_BYTES {
        return Ok(true);
    }
    *hashed_bytes = hashed_bytes.saturating_add(file.size);
    let mut bytes = Vec::new();
    handle
        .take(limits.max_file_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| GitReadError::WorktreeIndex)?;
    if bytes.len() as u64 > limits.max_file_bytes {
        return Ok(true);
    }
    Ok(comparer.compare(&file.path, base_id, &bytes)? != WorktreeContent::Unchanged)
}
