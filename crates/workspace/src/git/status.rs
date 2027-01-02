use super::{
    BaseTree, GitReadError, Workspace, WorktreeComparer, WorktreeContent, git_workspace,
    open_regular_file, path_presence, read_worktree_index,
};
use crate::{PathPresence, WalkLimits, walk::walk_scoped};
use gix::{
    Repository,
    index::{
        entry::{Stat, stat},
        fs::Metadata,
    },
};
use rhumbly_core::RelativePath;
use std::{collections::BTreeMap, fs::File, io::Read};

pub(super) const MAX_STATUS_HASH_BYTES: u64 = 64 * 1024 * 1024;

/// One path's read-only working-tree status relative to HEAD and the Git index.
#[derive(Debug)]
pub struct GitStatusPath {
    /// Canonical workspace-relative path.
    pub path: RelativePath,
    /// The index differs from HEAD.
    pub staged: bool,
    /// The worktree differs from the index or hashing was skipped.
    pub unstaged: bool,
    /// The path is not present in the Git index.
    pub untracked: bool,
}

/// Bounded Git working-tree status.
#[derive(Debug, Default)]
pub struct GitStatus {
    /// Paths in deterministic order.
    pub paths: Vec<GitStatusPath>,
    /// Additional changed paths exist beyond the requested output limit.
    pub truncated: bool,
    /// Reasons hashing was skipped for a path.
    pub notes: Vec<String>,
}

/// A tracked file as the Git index recorded it.
pub(super) struct IndexedFile {
    pub(super) id: gix::ObjectId,
    stat: Stat,
    /// The file could have changed after Git recorded it without a visible change of its times.
    racy: bool,
}

impl IndexedFile {
    /// Whether size, times and identity prove the file unchanged, as `git status` decides it.
    pub(super) fn is_untouched(&self, file: &File) -> bool {
        !self.racy
            && Metadata::from_file(file)
                .ok()
                .and_then(|metadata| Stat::from_fs(&metadata).ok())
                .is_some_and(|current| self.stat.matches(&current, stat::Options::default()))
    }
}

/// Compares HEAD, the index, and eligible worktree files without invoking Git.
pub fn status(workspace: &Workspace, max_paths: usize) -> Result<GitStatus, GitReadError> {
    status_with_budget(workspace, max_paths, MAX_STATUS_HASH_BYTES)
}

fn status_with_budget(
    workspace: &Workspace,
    max_paths: usize,
    hash_budget: u64,
) -> Result<GitStatus, GitReadError> {
    if workspace.git_dir.is_none() {
        return Ok(GitStatus::default());
    }

    let limits = WalkLimits::default();
    let current =
        walk_scoped(workspace, &limits, || false, None)?.ok_or(GitReadError::Interrupted)?;
    let worktree = current
        .files
        .iter()
        .map(|file| (file.path.clone(), file))
        .collect::<BTreeMap<_, _>>();
    let repository =
        gix::discover(&workspace.root).map_err(|source| crate::WorkspaceError::Git {
            path: workspace.root.clone(),
            source,
        })?;
    let discovered = git_workspace(&workspace.root, &repository)?;
    if discovered.root != workspace.root || discovered.git_dir != workspace.git_dir {
        return Err(
            crate::WorkspaceError::UntrustedRepositoryLayout(workspace.root.clone()).into(),
        );
    }

    let head = if workspace.revision.is_some() {
        BaseTree::resolve(workspace, "HEAD")?
            .files(&limits, || false)?
            .ok_or(GitReadError::Interrupted)?
            .blobs
    } else {
        BTreeMap::new()
    };
    let indexed = read_index_paths(&repository)?;
    let mut statuses = BTreeMap::new();
    let mut notes = Vec::new();
    let mut hashed_bytes = 0_u64;
    let mut comparer = WorktreeComparer::new(&repository);
    for (path, entry) in &indexed {
        let staged = head.get(path) != Some(&entry.id);
        let opened = match worktree.get(path) {
            Some(_) => {
                open_regular_file(&workspace.root, path).map_err(|_| GitReadError::WorktreeIndex)?
            }
            None => None,
        };
        let untouched = opened.as_ref().is_some_and(|file| entry.is_untouched(file));
        let (unstaged, skipped) = match worktree.get(path) {
            Some(_) if untouched => (false, None),
            Some(file) if file.oversized => (true, Some("file exceeds per-file hashing limit")),
            Some(file) if hashed_bytes.saturating_add(file.size) > hash_budget => {
                (true, Some("total Git status hashing budget reached"))
            }
            Some(file) => {
                hashed_bytes = hashed_bytes.saturating_add(file.size);
                let file = opened.ok_or(GitReadError::WorktreeIndex)?;
                let mut bytes = Vec::new();
                file.take(limits.max_file_bytes + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| GitReadError::WorktreeIndex)?;
                if bytes.len() as u64 > limits.max_file_bytes {
                    (true, Some("file grew beyond per-file hashing limit"))
                } else {
                    let content = comparer.compare(path, entry.id, &bytes)?;
                    (content != WorktreeContent::Unchanged, None)
                }
            }
            None => (
                !matches!(
                    path_presence(&workspace.root, path),
                    Ok(PathPresence::RegularFile)
                ),
                None,
            ),
        };
        if let Some(reason) = skipped {
            notes.push(format!("{reason}; reported as unstaged: {}", path.as_str()));
        }
        if staged || unstaged {
            statuses.insert(
                path.clone(),
                GitStatusPath {
                    path: path.clone(),
                    staged,
                    unstaged,
                    untracked: false,
                },
            );
        }
    }
    for path in head.keys().filter(|path| !indexed.contains_key(*path)) {
        statuses.insert(
            path.clone(),
            GitStatusPath {
                path: path.clone(),
                staged: true,
                unstaged: false,
                untracked: false,
            },
        );
    }
    for (path, file) in &worktree {
        if indexed.contains_key(path) {
            continue;
        }
        if file.oversized {
            notes.push(format!(
                "file exceeds per-file hashing limit; reported as unstaged: {}",
                path.as_str()
            ));
        }
        statuses.insert(
            path.clone(),
            GitStatusPath {
                path: path.clone(),
                staged: false,
                unstaged: file.oversized,
                untracked: true,
            },
        );
    }

    let truncated = statuses.len() > max_paths;
    Ok(GitStatus {
        paths: statuses.into_values().take(max_paths).collect(),
        truncated,
        notes,
    })
}

pub(super) fn read_index_paths(
    repository: &Repository,
) -> Result<BTreeMap<RelativePath, IndexedFile>, GitReadError> {
    let Some(index) = read_worktree_index(repository)? else {
        return Ok(BTreeMap::new());
    };
    index
        .entries()
        .iter()
        .filter(|entry| entry.mode != gix::index::entry::Mode::COMMIT)
        .map(|entry| {
            let path =
                std::str::from_utf8(entry.path(&index)).map_err(|_| GitReadError::InvalidPath)?;
            let path = RelativePath::new(path).map_err(|_| GitReadError::InvalidPath)?;
            let file = IndexedFile {
                id: entry.id,
                stat: entry.stat,
                racy: entry
                    .stat
                    .is_racy(index.timestamp(), stat::Options::default()),
            };
            Ok((path, file))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};
    use tempfile::tempdir;

    fn git(repo: &Path, args: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
        let status = std::process::Command::new("git")
            .current_dir(repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", repo.join("absent-git-config"))
            .args([
                "-c",
                "user.name=Rhumbly",
                "-c",
                "user.email=rhumbly@example.invalid",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args)
            .status()?;
        assert!(status.success());
        Ok(())
    }

    /// Large repositories exceed the budget, and Git does not read untouched files either.
    #[test]
    fn untouched_files_need_no_hashing() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        let root = directory.path();
        for name in ["same.rs", "edited.rs", "touched.rs"] {
            fs::write(root.join(name), "fn main() {}\n")?;
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
            fs::File::options()
                .write(true)
                .open(root.join(name))?
                .set_modified(old)?;
        }
        git(root, &["init", "-q"])?;
        git(root, &["add", "."])?;
        git(root, &["commit", "-q", "-m", "initial"])?;
        // The same size and another time: only reading the file tells the two apart.
        fs::write(root.join("edited.rs"), "fn mean() {}\n")?;
        fs::write(root.join("touched.rs"), "fn main() {}\n")?;
        let workspace = crate::discover(root)?;
        let unstaged = |budget| -> Result<Vec<String>, GitReadError> {
            let report = status_with_budget(&workspace, 20, budget)?;
            Ok(report
                .paths
                .iter()
                .map(|entry| entry.path.as_str().to_owned())
                .collect())
        };
        assert_eq!(unstaged(0)?, ["edited.rs", "touched.rs"]);
        assert_eq!(unstaged(MAX_STATUS_HASH_BYTES)?, ["edited.rs"]);
        Ok(())
    }

    #[test]
    fn budget_exhaustion_reports_unstaged_with_note() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        let root = directory.path();
        fs::write(root.join("tracked.rs"), "fn main() {}\n")?;
        git(root, &["init", "-q"])?;
        git(root, &["add", "tracked.rs"])?;
        git(root, &["commit", "-q", "-m", "initial"])?;
        // Another time than Git recorded, so that only hashing could clear the file.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(root.join("tracked.rs"))?
            .set_modified(old)?;
        let workspace = crate::discover(root)?;
        let report = status_with_budget(&workspace, 20, 0)?;
        assert!(
            report
                .paths
                .iter()
                .any(|entry| { entry.path.as_str() == "tracked.rs" && entry.unstaged })
        );
        assert!(
            report
                .notes
                .iter()
                .any(|note| note.contains("total Git status hashing budget reached"))
        );
        Ok(())
    }
}
