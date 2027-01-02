//! Worktree drift for read-only queries, using their pinned file records.

use crate::{SearchError, deadline::Deadline};
use rhumbly_core::{Freshness, Language, RelativePath, language_for_path};
use rhumbly_index::{StatusReport, compare_pinned};
use rhumbly_store::{FileRecord, GenerationId, PublishedGeneration};
use rhumbly_workspace::Workspace;
use std::time::Duration;

pub(crate) fn structural(path: &RelativePath, language: Option<Language>) -> bool {
    language_for_path(path).is_some_and(|found| language.is_none_or(|selected| found == selected))
}

/// The scoped comparison and whether it covered every eligible file.
pub struct WorktreeCheck {
    changes: Option<StatusReport>,
    complete: bool,
}

impl WorktreeCheck {
    /// Compares the query's pinned file inventory with the current worktree.
    /// Pass all pinned records in scope, in path order.
    pub fn compare(
        workspace: &Workspace,
        generation: &PublishedGeneration,
        files: &[FileRecord],
        budget: Duration,
        scope: impl Fn(&RelativePath) -> bool,
    ) -> Self {
        let deadline = Deadline::after(budget);
        match compare_pinned(workspace, generation, files, scope, || deadline.expired()) {
            Ok(Some((changes, complete))) => Self {
                changes: Some(changes),
                complete,
            },
            _ => Self::incomplete(),
        }
    }

    pub(crate) fn unless_checked(
        checked: Option<GenerationId>,
        workspace: &Workspace,
        generation: &PublishedGeneration,
        files: &[FileRecord],
        deadline: Deadline,
        scope: impl Fn(&RelativePath) -> bool,
    ) -> Self {
        if checked == Some(generation.id) {
            Self {
                changes: None,
                complete: true,
            }
        } else {
            Self::compare(workspace, generation, files, deadline.remaining(), scope)
        }
    }

    pub(crate) fn incomplete() -> Self {
        Self {
            changes: None,
            complete: false,
        }
    }

    /// Counts and example paths from the comparison, if available.
    pub fn changes(&self) -> Option<&StatusReport> {
        self.changes.as_ref()
    }

    /// Whether the comparison finished with adequate filesystem coverage.
    pub fn complete(&self) -> bool {
        self.complete
    }

    /// Refuses drift or an incomplete comparison for a strict query.
    pub fn enforce(&self, strict: bool) -> Result<(), SearchError> {
        if strict {
            if let Some(changes) = self
                .changes()
                .filter(|changes| changes.freshness == Freshness::Stale)
            {
                return Err(SearchError::Stale(
                    changes.added + changes.modified + changes.deleted,
                ));
            }
            if !self.complete() {
                return Err(SearchError::FreshnessUnverified);
            }
        }
        Ok(())
    }

    /// Applies worktree drift without weakening the query's existing freshness rules.
    pub fn freshness(&self, existing: Freshness) -> Freshness {
        if self
            .changes()
            .is_some_and(|changes| changes.freshness == Freshness::Stale)
        {
            Freshness::Stale
        } else if !self.complete() && existing == Freshness::Fresh {
            Freshness::Partial
        } else {
            existing
        }
    }

    /// One notice about this comparison, for CLI and structured responses.
    pub fn notice(&self) -> Option<String> {
        if let Some(changes) = self
            .changes()
            .filter(|changes| changes.freshness == Freshness::Stale)
        {
            Some(format!(
                "index is behind the worktree: {} added, {} modified, {} deleted; {}; run `rhumbly index`",
                changes.added,
                changes.modified,
                changes.deleted,
                if self.complete() {
                    "results can miss them"
                } else {
                    "freshness check was incomplete"
                }
            ))
        } else if !self.complete() {
            Some("worktree freshness check was incomplete; retry with more time or run `rhumbly index`".to_owned())
        } else {
            None
        }
    }
}

/// Recovery notice for reports that represent a missing generation as unavailable.
pub const NO_INDEX_NOTICE: &str = "no published index; run `rhumbly index`";
