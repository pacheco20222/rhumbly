use super::{BaseFiles, BaseTree, GitReadError};
use crate::{WalkLimits, WorkspaceError};
use gix::{
    ObjectId,
    object::{Kind, tree::EntryKind},
};
use rhumbly_core::RelativePath;
use std::collections::BTreeSet;

const MAX_TREE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 4096;
const MAX_TOTAL_PATH_BYTES: usize = 64 * 1024 * 1024;

pub(super) fn list(
    base: &BaseTree,
    limits: &WalkLimits,
    cancelled: impl Fn() -> bool,
) -> Result<Option<BaseFiles>, GitReadError> {
    let mut listing = Listing {
        files: BaseFiles::default(),
        pending: vec![(base.tree, String::new(), 0)],
        entries: 0,
        path_bytes: 0,
        limits,
    };
    while let Some((id, prefix, depth)) = listing.pending.pop() {
        if cancelled() {
            return Ok(None);
        }
        let header = base
            .repository
            .find_header(id)
            .map_err(GitReadError::Object)?;
        if header.kind() != Kind::Tree {
            listing.truncate("invalid_base_tree");
            break;
        }
        if header.size() > MAX_TREE_BYTES {
            listing.truncate("base_tree_size");
            break;
        }
        let tree = base
            .repository
            .find_tree(id)
            .map_err(GitReadError::Object)?;
        let mut names = BTreeSet::new();
        for entry in tree.iter() {
            if cancelled() {
                return Ok(None);
            }
            let entry = entry.map_err(GitReadError::Object)?;
            if !listing.admit(&entry, &prefix, depth, &mut names)? {
                return Ok(Some(listing.files));
            }
        }
    }
    Ok(Some(listing.files))
}

struct Listing<'a> {
    files: BaseFiles,
    pending: Vec<(ObjectId, String, usize)>,
    entries: usize,
    path_bytes: usize,
    limits: &'a WalkLimits,
}

impl Listing<'_> {
    fn truncate(&mut self, reason: &'static str) -> bool {
        self.files.truncation.insert(reason);
        self.files.incomplete = true;
        false
    }

    fn admit<'tree>(
        &mut self,
        entry: &gix::object::tree::EntryRef<'_, 'tree>,
        prefix: &str,
        depth: usize,
        names: &mut BTreeSet<&'tree gix::bstr::BStr>,
    ) -> Result<bool, GitReadError> {
        self.entries += 1;
        if self.entries > self.limits.max_files {
            return Err(WorkspaceError::TooManyFiles(self.limits.max_files).into());
        }
        self.files.has_gitlinks |= entry.mode().kind() == EntryKind::Commit;
        let raw = entry.detach().filename;
        if !self.charge_path(prefix.len(), raw.len()) {
            return Ok(false);
        }
        if !names.insert(raw) {
            return Ok(self.truncate("duplicate_tree_entry"));
        }
        let Ok(name) = std::str::from_utf8(raw) else {
            self.files.truncation.insert("unsupported_path");
            return Ok(true);
        };
        if name.is_empty() || name.contains('/') {
            return Err(GitReadError::InvalidPath);
        }
        if !matches!(name, ".git" | ".rhumbly") {
            self.record(entry, format!("{prefix}{name}"), depth)?;
        }
        Ok(true)
    }

    fn charge_path(&mut self, prefix_bytes: usize, name_bytes: usize) -> bool {
        let length = prefix_bytes + name_bytes;
        if name_bytes > MAX_PATH_BYTES || length > MAX_PATH_BYTES {
            return self.truncate("base_path_length");
        }
        self.path_bytes += length;
        if self.path_bytes > MAX_TOTAL_PATH_BYTES {
            return self.truncate("base_path_bytes");
        }
        true
    }

    fn record(
        &mut self,
        entry: &gix::object::tree::EntryRef<'_, '_>,
        value: String,
        depth: usize,
    ) -> Result<(), GitReadError> {
        let path = RelativePath::new(&value).map_err(|_| GitReadError::InvalidPath)?;
        match entry.mode().kind() {
            EntryKind::Tree if depth + 1 < self.limits.max_depth => {
                self.pending
                    .push((entry.id().detach(), format!("{value}/"), depth + 1));
            }
            EntryKind::Tree => {
                self.files.truncation.insert("walk_depth");
            }
            EntryKind::Commit => {
                self.files.gitlinks.insert(path);
            }
            EntryKind::Blob | EntryKind::BlobExecutable => {
                self.files.blobs.insert(path, entry.id().detach());
            }
            EntryKind::Link => {
                self.files.links.insert(path, entry.id().detach());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{BaseFiles, Listing, MAX_TOTAL_PATH_BYTES, WalkLimits};

    #[test]
    fn cumulative_path_budget_marks_the_listing_incomplete() {
        let mut listing = Listing {
            files: BaseFiles::default(),
            pending: Vec::new(),
            entries: 0,
            path_bytes: MAX_TOTAL_PATH_BYTES - 4,
            limits: &WalkLimits::default(),
        };
        assert!(listing.charge_path(2, 2));
        assert!(!listing.charge_path(0, 1));
        assert!(listing.files.incomplete);
        assert!(listing.files.truncation.contains("base_path_bytes"));
    }
}
