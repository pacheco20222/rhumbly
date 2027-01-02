//! Read-only commit and blob access for a discovered Git workspace.

use crate::{
    PathPresence, WalkLimits, WalkOutcome, Workspace, WorkspaceError, git_workspace,
    open_regular_file, path_presence, walk::walk_scoped,
};
use gix::{ObjectId, Repository};
use rhumbly_core::{RelativePath, Revision};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    sync::{Arc, Mutex},
    time::SystemTime,
};

mod changed;
mod hunks;
mod line_endings;
mod revision;
mod status;
mod tree;
pub use changed::{ChangedFiles, changed_since};
pub use hunks::line_hunks;
pub use line_endings::{WorktreeComparer, WorktreeContent, lf_line_endings};
pub use status::{GitStatus, GitStatusPath, status};
use thiserror::Error;

/// Git evidence could not be read within the workspace scope.
#[derive(Debug, Error)]
pub enum GitReadError {
    #[error("impact requires a Git worktree")]
    NotGit,
    #[error("could not resolve base as a Git commit")]
    InvalidBase,
    #[error("could not read base Git objects")]
    Object(#[source] gix::Error),
    #[error("could not apply Git line-ending settings")]
    LineEndings(#[source] gix::Error),
    #[error("Git worktree index is unreadable, split, or exceeds the size limit")]
    WorktreeIndex,
    #[error("invalid path in base Git tree")]
    InvalidPath,
    #[error("Git status cannot hash a worktree file above the size limit")]
    OversizedFile,
    #[error("Git status enumeration was interrupted")]
    Interrupted,
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
}

/// Returns the staged file paths without running Git or following gitlinks.
pub fn tracked_paths(workspace: &Workspace) -> Result<BTreeSet<RelativePath>, GitReadError> {
    let Some(directory) = &workspace.git_dir else {
        return Ok(BTreeSet::new());
    };
    let repository = gix::open_opts(directory, gix::open::Options::isolated())
        .map_err(|_| GitReadError::WorktreeIndex)?;
    let Some(index) = read_worktree_index(&repository)? else {
        return Ok(BTreeSet::new());
    };
    index
        .entries()
        .iter()
        .filter(|entry| entry.mode != gix::index::entry::Mode::COMMIT)
        .map(|entry| {
            let path =
                std::str::from_utf8(entry.path(&index)).map_err(|_| GitReadError::InvalidPath)?;
            RelativePath::new(path).map_err(|_| GitReadError::InvalidPath)
        })
        .collect()
}

pub(super) fn read_worktree_index(
    repository: &Repository,
) -> Result<Option<gix::index::State>, GitReadError> {
    const MAX_INDEX_BYTES: usize = 64 * 1024 * 1024;
    let dir = repository.git_dir();
    let index = RelativePath::new("index").map_err(WorkspaceError::from)?;
    match path_presence(dir, &index) {
        Ok(PathPresence::Missing) => return Ok(None),
        Ok(PathPresence::RegularFile) => {}
        _ => return Err(GitReadError::WorktreeIndex),
    }
    let file = open_regular_file(dir, &index)
        .map_err(|_| GitReadError::WorktreeIndex)?
        .ok_or(GitReadError::WorktreeIndex)?;
    // Entries that changed at or after this time cannot be trusted by their file times.
    let written = file
        .metadata()
        .and_then(|metadata| metadata.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut data = Vec::new();
    file.take(MAX_INDEX_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| GitReadError::WorktreeIndex)?;
    if data.len() > MAX_INDEX_BYTES {
        return Err(GitReadError::WorktreeIndex);
    }
    let (index, _) = gix::index::State::from_bytes(
        &data,
        written.into(),
        repository.object_hash(),
        gix::index::decode::Options {
            thread_limit: Some(1),
            alloc_limit_bytes: Some(MAX_INDEX_BYTES),
            ..Default::default()
        },
    )
    .map_err(|_| GitReadError::WorktreeIndex)?;
    if index.link().is_some() {
        return Err(GitReadError::WorktreeIndex);
    }
    Ok(Some(index))
}

/// A commit tree pinned to an object ID.
pub struct BaseTree {
    repository: Repository,
    tree: ObjectId,
    pub revision: Revision,
}

impl BaseTree {
    pub fn resolve(workspace: &Workspace, base: &str) -> Result<Self, GitReadError> {
        if workspace.git_dir.is_none() {
            return Err(GitReadError::NotGit);
        }
        let repository = gix::discover(&workspace.root).map_err(|source| WorkspaceError::Git {
            path: workspace.root.clone(),
            source,
        })?;
        let discovered = git_workspace(&workspace.root, &repository)?;
        if discovered.root != workspace.root || discovered.git_dir != workspace.git_dir {
            return Err(WorkspaceError::UntrustedRepositoryLayout(workspace.root.clone()).into());
        }
        let commit = revision::resolve(&repository, base)?;
        let tree = commit.tree_id().map_err(GitReadError::Object)?.detach();
        let revision = Revision::new(commit.id.to_string()).map_err(WorkspaceError::from)?;
        drop(commit);
        Ok(Self {
            repository,
            tree,
            revision,
        })
    }

    /// Enumerates validated regular blob paths without following links or reading blobs.
    /// An interrupted listing must not be compared as a complete base tree.
    pub fn files(
        &self,
        limits: &WalkLimits,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<BaseFiles>, GitReadError> {
        tree::list(self, limits, cancelled)
    }

    /// Walks the impact scope without entering submodules from either side.
    pub fn worktree_files(
        &self,
        workspace: &Workspace,
        limits: &WalkLimits,
        base_files: &mut BaseFiles,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<WalkOutcome>, GitReadError> {
        if cancelled() {
            return Ok(None);
        }
        self.add_indexed_gitlinks(base_files)?;
        let submodules = Arc::new(Mutex::new(std::mem::take(&mut base_files.gitlinks)));
        let outcome = walk_scoped(workspace, limits, cancelled, Some(Arc::clone(&submodules)))?;
        base_files.gitlinks =
            std::mem::take(&mut *submodules.lock().unwrap_or_else(|error| error.into_inner()));
        base_files.has_gitlinks |= !base_files.gitlinks.is_empty();
        Ok(outcome)
    }

    /// Gitlink paths in the current Git index, including uninitialized submodules.
    fn add_indexed_gitlinks(&self, files: &mut BaseFiles) -> Result<(), GitReadError> {
        let index = match read_worktree_index(&self.repository) {
            Ok(Some(index)) => index,
            Ok(None) => return Ok(()),
            // A split, oversized or unreadable index must not make impact unusable on large
            // repositories: gitlinks are then unknown, which reports `submodules_not_compared`.
            Err(GitReadError::WorktreeIndex) => {
                files.has_gitlinks = true;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        for entry in index
            .entries()
            .iter()
            .filter(|entry| entry.mode == gix::index::entry::Mode::COMMIT)
        {
            files.has_gitlinks = true;
            if let Ok(path) = std::str::from_utf8(entry.path(&index))
                && let Ok(path) = RelativePath::new(path)
            {
                files.gitlinks.insert(path);
            }
        }
        Ok(())
    }

    pub fn blob(&self, id: BlobId, max_bytes: u64) -> Result<Option<Vec<u8>>, GitReadError> {
        line_endings::read_blob(&self.repository, id, max_bytes)
    }

    /// Compares worktree files with blobs of this tree, allowing for Git's line-ending conversion.
    pub fn worktree_comparer(&self) -> WorktreeComparer<'_> {
        WorktreeComparer::new(&self.repository)
    }
}

/// A content-addressed blob in the base tree.
pub type BlobId = ObjectId;

/// The eligible regular blobs found in the base tree.
#[derive(Default)]
pub struct BaseFiles {
    pub blobs: BTreeMap<RelativePath, BlobId>,
    pub gitlinks: BTreeSet<RelativePath>,
    pub has_gitlinks: bool,
    /// Symlinks, whose blobs hold the target text.
    pub links: BTreeMap<RelativePath, BlobId>,
    pub truncation: BTreeSet<&'static str>,
    pub incomplete: bool,
}

mod scope;
pub use scope::DeletedScope;

#[cfg(test)]
mod tests {
    use super::line_hunks;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn hunks_reconstruct_after_and_point_to_byte_boundaries(
            before in proptest::collection::vec("[a-zé]{0,10}\r?\n?", 0..24),
            after in proptest::collection::vec("[a-zé]{0,10}\r?\n?", 0..24),
        ) {
            let before = before.concat();
            let after = after.concat();
            let mut previous = (0, 0);
            for hunk in line_hunks(before.as_bytes(), after.as_bytes(), false) {
                let (old, new) = hunk.ok_or_else(|| TestCaseError::fail("invalid hunk range"))?;
                let starts = (old.start() as usize, new.start() as usize);
                let ends = (old.end() as usize, new.end() as usize);
                let unchanged = before.get(previous.0..starts.0);
                prop_assert!(unchanged.is_some());
                prop_assert_eq!(unchanged, after.get(previous.1..starts.1));
                prop_assert!(before.get(starts.0..ends.0).is_some());
                prop_assert!(after.get(starts.1..ends.1).is_some());
                previous = ends;
            }
            prop_assert_eq!(before.get(previous.0..), after.get(previous.1..));
        }
    }
}
