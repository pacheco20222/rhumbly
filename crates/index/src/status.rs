use crate::{IndexError, PublishedState, published::read_with};
use rhumbly_core::{Freshness, RelativePath, Revision};
use rhumbly_store::GenerationId;
use rhumbly_workspace::{WalkLimits, Workspace, walk};
use std::path::Path;

mod changes;
mod coverage;
mod paths;
use changes::Changes;
pub use changes::compare_pinned;
pub use coverage::{StatusCoverage, StatusLanguageCoverage};
pub use paths::{
    FileStatus, FileStatusState, MAX_STATUS_PATHS, PathStatusReport, StatusPathsError,
    status_paths, status_paths_with_limits,
};

/// Why the index is unavailable for the current workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusReason {
    /// The index belongs to another canonical workspace root.
    RootMismatch,
}

impl StatusReason {
    /// Returns the stable status reason label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RootMismatch => "root_mismatch",
        }
    }
}

/// Current workspace changes relative to the pinned published generation.
/// Edits that preserve both size and mtime can evade detection because status
/// skips rehashing files with matching metadata.
#[derive(Debug)]
pub struct StatusReport {
    /// Whether the published index matches the current worktree.
    pub freshness: Freshness,
    /// Reason when the index is unavailable for this workspace.
    pub reason: Option<StatusReason>,
    /// Recovery instructions when the index belongs to another root.
    pub remedy: Option<String>,
    /// Pinned generation, if an index has been published.
    pub generation: Option<GenerationId>,
    /// Current Git revision.
    pub revision: Option<Revision>,
    /// Whether the current revision differs from the published revision.
    pub revision_changed: bool,
    /// Number of new files.
    pub added: usize,
    /// Number of changed files.
    pub modified: usize,
    /// Unstable records counted as modified.
    pub unstable: usize,
    /// Number of removed files.
    pub deleted: usize,
    /// First 20 added paths.
    pub added_paths: Vec<RelativePath>,
    /// First 20 modified paths.
    pub modified_paths: Vec<RelativePath>,
    /// First 20 deleted paths.
    pub deleted_paths: Vec<RelativePath>,
    /// Directories at the depth limit whose contents were not walked.
    pub too_deep: usize,
    /// Optional extraction and workspace manifest coverage.
    pub coverage: Option<StatusCoverage>,
}

impl StatusReport {
    fn unavailable(revision: Option<Revision>, reason: Option<StatusReason>) -> Self {
        Self {
            freshness: Freshness::Unavailable,
            reason,
            remedy: None,
            generation: None,
            revision,
            revision_changed: false,
            added: 0,
            modified: 0,
            unstable: 0,
            deleted: 0,
            added_paths: Vec::new(),
            modified_paths: Vec::new(),
            deleted_paths: Vec::new(),
            too_deep: 0,
            coverage: None,
        }
    }
}

/// Compares the workspace with a consistently read published generation.
pub fn status(start: &Path) -> Result<StatusReport, IndexError> {
    status_inner(start, false)
}

/// Compares the workspace and includes extraction and manifest coverage.
pub fn status_with_coverage(start: &Path) -> Result<StatusReport, IndexError> {
    status_inner(start, true)
}

fn status_inner(start: &Path, include_coverage: bool) -> Result<StatusReport, IndexError> {
    let state = read_with(start, |_, store| {
        if include_coverage {
            Ok(coverage::pinned(store)?.map(|(snapshot, languages)| (snapshot, Some(languages))))
        } else {
            Ok(store.published_snapshot()?.map(|snapshot| (snapshot, None)))
        }
    })?;
    match state {
        PublishedState::Unavailable(workspace) => unavailable(workspace, None, include_coverage),
        PublishedState::RootMismatch {
            workspace,
            index_dir,
        } => unavailable(workspace, Some(&index_dir), include_coverage),
        PublishedState::Available {
            workspace,
            snapshot: (snapshot, languages),
        } => {
            let limits = WalkLimits::default();
            let current = walk(&workspace, &limits)?;
            let coverage =
                languages.map(|languages| StatusCoverage::new(languages, &current.files));
            let (generation, files) = snapshot;
            let Some(changes) = Changes::compare(
                &workspace.root,
                &files,
                current.files,
                &limits,
                |_| true,
                || false,
            )?
            else {
                return Ok(StatusReport::unavailable(workspace.revision, None));
            };
            let revision_changed = generation.revision != workspace.revision;
            let mut report = changes.report(
                generation.id,
                workspace.revision,
                revision_changed,
                current.skipped.too_deep,
            );
            report.coverage = coverage;
            Ok(report)
        }
    }
}

fn unavailable(
    workspace: Workspace,
    mismatch: Option<&Path>,
    include_coverage: bool,
) -> Result<StatusReport, IndexError> {
    let current = include_coverage
        .then(|| walk(&workspace, &WalkLimits::default()))
        .transpose()?;
    let mut report = StatusReport::unavailable(
        workspace.revision,
        mismatch.map(|_| StatusReason::RootMismatch),
    );
    report.remedy = Some(mismatch.map_or_else(
        || "run `rhumbly index`".to_owned(),
        |index_dir| {
            format!(
                "delete {} and run `rhumbly init`",
                rhumbly_core::simplified(index_dir).display()
            )
        },
    ));
    if let Some(current) = current {
        report.coverage = Some(StatusCoverage::new(Vec::new(), &current.files));
        report.too_deep = current.skipped.too_deep;
    }
    Ok(report)
}
