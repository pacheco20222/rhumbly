//! Tracked symlinks, compared by target text as Git does. A link is never followed.

use super::Comparison;
use crate::impact::{Change, Evidence, FileChange, ImpactError};
use rhumbly_core::{ByteRange, ContentHash, RelativePath};
use rhumbly_workspace::{PathPresence, git::BlobId, path_presence};
use std::{io, path::Path};

enum Link {
    Target(Vec<u8>),
    /// A symlink that this platform cannot read without following it.
    #[cfg_attr(unix, allow(dead_code))]
    Opaque,
    /// Missing, or no longer a symlink.
    Absent,
}

impl Comparison<'_, '_> {
    /// Returns `false` when the comparison must stop.
    pub(super) fn compare_links(&mut self) -> Result<bool, ImpactError> {
        for (path, old) in self.links.clone() {
            if self.deadline.expired() || !self.compare_link(&path, old)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn compare_link(&mut self, path: &RelativePath, old: BlobId) -> Result<bool, ImpactError> {
        if !self.scope.includes(path) {
            self.report.mark_uncompared();
            return Ok(true);
        }
        match read_link(&self.workspace.root, path) {
            Ok(Link::Target(target)) if self.comparer.stores_as(old, &target)? => Ok(true),
            Ok(Link::Target(target)) => self.changed_link(path, old, Some(&target)),
            Ok(Link::Opaque) => {
                self.report.mark_uncompared();
                Ok(true)
            }
            Ok(Link::Absent) => match path_presence(&self.workspace.root, path) {
                Ok(PathPresence::Missing) => self.changed_link(path, old, None),
                // The walk found the file that replaced the link.
                Ok(PathPresence::RegularFile) => Ok(true),
                Ok(PathPresence::Unsupported) => self.skipped_file(path, Change::Unsupported),
                Err(_) => self.skipped_file(path, Change::Unreadable),
            },
            Err(_) => self.skipped_file(path, Change::Unreadable),
        }
    }

    fn changed_link(
        &mut self,
        path: &RelativePath,
        old: BlobId,
        target: Option<&[u8]>,
    ) -> Result<bool, ImpactError> {
        let Some(before) = self.base.blob(old, self.limits.max_file_bytes)? else {
            self.incomplete("file_size");
            return Ok(true);
        };
        let kind = if target.is_some() {
            Change::Modified
        } else {
            self.report
                .test_recommendation
                .require_full_suite("untracked_or_deleted_files");
            Change::Deleted
        };
        self.report.note("changed_symlinks");
        self.record_file(FileChange {
            path: path.clone(),
            kind,
            before: evidence(self.base.revision.as_str(), &before),
            after: target.and_then(|target| evidence("worktree", target)),
            binary: false,
            hunks: Vec::new(),
            untracked: false,
        })
    }
}

fn evidence(revision: &str, target: &[u8]) -> Option<Evidence> {
    let range = ByteRange::new(0, target.len() as u64).ok()?;
    let hash = ContentHash::new(*blake3::hash(target).as_bytes());
    Some(Evidence::new(revision, hash, range, "rhumbly.git-blob/1"))
}

#[cfg(unix)]
fn read_link(root: &Path, path: &RelativePath) -> io::Result<Link> {
    Ok(rhumbly_workspace::read_workspace_symlink(root, path)?.map_or(Link::Absent, Link::Target))
}

#[cfg(not(unix))]
fn read_link(root: &Path, path: &RelativePath) -> io::Result<Link> {
    match root.join(path.as_str()).symlink_metadata() {
        Ok(metadata) if metadata.is_symlink() => Ok(Link::Opaque),
        Ok(_) => Ok(Link::Absent),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Link::Absent),
        Err(error) => Err(error),
    }
}
