use super::{ImpactError, ImpactReport, ImpactRequest, dependents::Root};
use crate::deadline::Deadline;
use rhumbly_core::{ContentHash, Freshness, RelativePath};
use rhumbly_store::CallSnapshot;
use rhumbly_workspace::{
    PathPresence, WalkLimits, WalkOutcome, WalkedFile, Workspace,
    git::{
        BaseFiles, BaseTree, BlobId, DeletedScope, WorktreeComparer, WorktreeContent, tracked_paths,
    },
    open_regular_file, path_presence, stamps,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
};

mod files;
mod links;
mod merge;

pub(super) struct Comparison<'a, 'index> {
    workspace: &'a Workspace,
    base: &'a BaseTree,
    request: &'a ImpactRequest,
    deadline: Deadline,
    snapshot: Option<&'a CallSnapshot<'index>>,
    report: &'a mut ImpactReport,
    limits: WalkLimits,
    scope: DeletedScope<'a>,
    comparer: WorktreeComparer<'a>,
    bytes_read: u64,
    /// Paths in the Git index, or `None` when it cannot be read.
    tracked: Option<BTreeSet<RelativePath>>,
    /// Base symlinks, by path.
    links: BTreeMap<RelativePath, BlobId>,
    /// Untracked files are compared after every tracked one.
    comparing_untracked: bool,
}

impl<'a, 'index> Comparison<'a, 'index> {
    pub(super) fn new(
        workspace: &'a Workspace,
        base: &'a BaseTree,
        request: &'a ImpactRequest,
        deadline: Deadline,
        snapshot: Option<&'a CallSnapshot<'index>>,
        report: &'a mut ImpactReport,
        limits: WalkLimits,
    ) -> Result<Self, ImpactError> {
        Ok(Self {
            workspace,
            base,
            request,
            deadline,
            snapshot,
            report,
            limits,
            scope: DeletedScope::new(workspace, base)?,
            comparer: base.worktree_comparer(),
            bytes_read: 0,
            tracked: tracked_paths(workspace).ok(),
            links: BTreeMap::new(),
            comparing_untracked: false,
        })
    }

    pub(super) fn collect(&mut self) -> Result<(Vec<Root>, Vec<WalkedFile>), ImpactError> {
        let deadline = self.deadline;
        let cancelled = || deadline.expired();
        let Some(mut base) = self.base.files(&self.limits, cancelled)? else {
            self.report.mark_file_set_partial();
            return Ok((Vec::new(), Vec::new()));
        };
        for &reason in &base.truncation {
            self.incomplete(reason);
        }
        if base.incomplete {
            self.report.mark_file_set_partial();
            self.note_submodules(&base);
            return Ok((Vec::new(), Vec::new()));
        }
        let current =
            self.base
                .worktree_files(self.workspace, &self.limits, &mut base, cancelled)?;
        self.note_submodules(&base);
        let Some(current) = current else {
            self.report.mark_file_set_partial();
            return Ok((Vec::new(), Vec::new()));
        };
        self.check_walk(&current, &base);
        self.links = std::mem::take(&mut base.links);
        let roots = self.merge(base, &current.files)?;
        Ok((roots, current.files))
    }

    fn note_submodules(&mut self, base: &BaseFiles) {
        if base.has_gitlinks {
            self.report.note("submodules_not_compared");
        }
        if base.has_gitlinks {
            self.report.mark_uncompared();
        }
    }

    fn check_walk(&mut self, current: &WalkOutcome, base: &BaseFiles) {
        let gitlinks = &base.gitlinks;
        // A symlink that the base also has is compared by its target.
        let compared = current
            .links
            .iter()
            .filter(|path| base.links.contains_key(*path))
            .count();
        if current.skipped.symlinks > compared {
            self.report.mark_uncompared();
        }
        if current.skipped.too_deep > 0 {
            self.incomplete("walk_depth");
        }
        if current.skipped.unreadable
            + current.skipped.ignore_errors
            + current.skipped.invalid_paths
            > 0
        {
            self.incomplete("incomplete_walk");
        }
        if let Some(snapshot) = self.snapshot
            && (snapshot.generation.revision != self.workspace.revision
                || snapshot.files.iter().any(|file| {
                    !is_submodule_path(&file.path, gitlinks)
                        && current
                            .files
                            .binary_search_by(|now| now.path.cmp(&file.path))
                            .is_err()
                }))
        {
            self.stale();
        }
    }

    fn compare_missing(
        &mut self,
        path: &RelativePath,
        old: BlobId,
        roots: &mut Vec<Root>,
    ) -> Result<bool, ImpactError> {
        match path_presence(&self.workspace.root, path) {
            Ok(PathPresence::Missing) => self.changed(path, Some(old), None, roots),
            Ok(PathPresence::Unsupported) => self.skipped_file(path, super::Change::Unsupported),
            Ok(PathPresence::RegularFile) | Err(_) => {
                self.skipped_file(path, super::Change::Unreadable)
            }
        }
    }

    fn compare_current(
        &mut self,
        now: &WalkedFile,
        old: Option<BlobId>,
        roots: &mut Vec<Root>,
    ) -> Result<bool, ImpactError> {
        if self.deadline.expired() {
            return Ok(false);
        }
        if now.oversized {
            self.incomplete("file_size");
            return Ok(true);
        }
        let Some(bytes) = read_current(self.workspace, now, self.limits.max_file_bytes) else {
            return self.skipped_file(&now.path, super::Change::Unreadable);
        };
        if !self.charge_read(bytes.len()) {
            return Ok(false);
        }
        let hash = ContentHash::new(*blake3::hash(&bytes).as_bytes());
        let fresh = self.snapshot.and_then(|snapshot| {
            snapshot
                .files
                .binary_search_by(|record| record.path.cmp(&now.path))
                .ok()
                .and_then(|index| snapshot.files.get(index))
                .and_then(|record| record.content_hash)
        }) == Some(hash);
        if !fresh && self.snapshot.is_some() {
            self.stale();
        }
        let link = self.links.get(&now.path).copied();
        let content = match (old, link) {
            (Some(id), _) => self.comparer.compare(&now.path, id, &bytes)?,
            (None, Some(id))
                if self.comparer.links_are_plain_files()
                    && self.comparer.stores_as(id, &bytes)? =>
            {
                WorktreeContent::Unchanged
            }
            (None, _) => WorktreeContent::Modified,
        };
        if content == WorktreeContent::Unchanged {
            return Ok(true);
        }
        let current = Current {
            bytes,
            hash,
            fresh,
            crlf_checkout: content == WorktreeContent::ModifiedCrlfCheckout,
        };
        self.changed(&now.path, old.or(link), Some(current), roots)
    }

    fn incomplete(&mut self, detail: &'static str) {
        self.report.truncate(detail);
        if self.report.freshness == Freshness::Fresh {
            self.report.freshness = Freshness::Partial;
        }
    }

    fn stale(&mut self) {
        self.report.freshness = Freshness::Stale;
        self.report.note("stale_index");
    }

    fn charge_read(&mut self, bytes: usize) -> bool {
        self.bytes_read = self.bytes_read.saturating_add(bytes as u64);
        if self.bytes_read > self.limits.max_total_bytes {
            self.incomplete("total_read_bytes");
            return false;
        }
        true
    }
}

fn is_submodule_path(path: &RelativePath, submodules: &BTreeSet<RelativePath>) -> bool {
    if submodules.is_empty() {
        return false;
    }
    submodules.contains(path)
        || path.as_str().match_indices('/').any(|(end, _)| {
            RelativePath::new(&path.as_str()[..end])
                .is_ok_and(|parent| submodules.contains(&parent))
        })
}

struct Current {
    bytes: Vec<u8>,
    hash: ContentHash,
    fresh: bool,
    crlf_checkout: bool,
}

fn read_current(workspace: &Workspace, now: &WalkedFile, max: u64) -> Option<Vec<u8>> {
    let mut file = open_regular_file(&workspace.root, &now.path).ok()??;
    let expected = (now.size, now.mtime_ns);
    if stamps(&file.metadata().ok()?).ok()? != expected {
        return None;
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(now.size.min(max) + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 == now.size && stamps(&file.metadata().ok()?).ok()? == expected)
        .then_some(bytes)
}
