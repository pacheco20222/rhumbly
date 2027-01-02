//! Walks the base tree and the worktree together. Untracked files come last.

use super::{Comparison, is_submodule_path};
use crate::impact::{ImpactError, dependents::Root};
use rhumbly_core::{RelativePath, language_for_path};
use rhumbly_workspace::{WalkedFile, git::BaseFiles};

impl Comparison<'_, '_> {
    pub(super) fn merge(
        &mut self,
        base: BaseFiles,
        current: &[WalkedFile],
    ) -> Result<Vec<Root>, ImpactError> {
        let mut untracked = Vec::new();
        let mut current = current
            .iter()
            .filter(|file| {
                let later = !base.blobs.contains_key(&file.path) && self.is_untracked(&file.path);
                if later {
                    untracked.push(*file);
                }
                !later
            })
            .collect::<Vec<_>>()
            .into_iter()
            .peekable();
        let mut roots = Vec::new();
        for (path, old) in base.blobs {
            if is_submodule_path(&path, &base.gitlinks) {
                continue;
            }
            while let Some(now) = current.next_if(|file| file.path < path) {
                if !self.compare_current(now, None, &mut roots)? {
                    return Ok(self.partial(roots));
                }
            }
            if let Some(now) = current.next_if(|file| file.path == path) {
                if !self.compare_current(now, Some(old), &mut roots)? {
                    return Ok(self.partial(roots));
                }
            } else {
                if self.deadline.expired() {
                    return Ok(self.partial(roots));
                }
                if !self.scope.includes(&path) {
                    self.report.mark_uncompared();
                } else if !self.compare_missing(&path, old, &mut roots)? {
                    return Ok(self.partial(roots));
                }
            }
        }
        for now in current {
            if !self.compare_current(now, None, &mut roots)? {
                return Ok(self.partial(roots));
            }
        }
        if !self.compare_links()? {
            return Ok(self.partial(roots));
        }
        // Sources first, so that scratch files do not use up `--limit`.
        untracked.sort_by_key(|file| language_for_path(&file.path).is_none());
        self.comparing_untracked = true;
        for now in untracked {
            if !self.compare_current(now, None, &mut roots)? {
                return Ok(self.partial(roots));
            }
        }
        Ok(roots)
    }

    fn is_untracked(&self, path: &RelativePath) -> bool {
        self.tracked
            .as_ref()
            .is_some_and(|tracked| !tracked.contains(path))
    }

    fn partial(&mut self, roots: Vec<Root>) -> Vec<Root> {
        self.report.mark_file_set_partial();
        roots
    }
}
