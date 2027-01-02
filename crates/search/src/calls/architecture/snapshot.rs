use super::{ArchitectureError, ArchitectureReport, ArchitectureRequest, FILE_CAP, scan};
use crate::{
    CoverageReason, SearchError, coverage_reason::note, deadline::Deadline, read_verified,
};
use rhumbly_core::Freshness;
use rhumbly_store::{CallSnapshot, StoreError};
use rhumbly_workspace::{Workspace, git::BaseTree};

const VERIFY_BYTES: u64 = 512 * 1024 * 1024;

pub(super) fn run(
    workspace: &Workspace,
    snapshot: &CallSnapshot<'_>,
    request: &ArchitectureRequest,
    deadline: Deadline,
) -> Result<Result<ArchitectureReport, ArchitectureError>, StoreError> {
    let mut report = ArchitectureReport::new();
    report.generation = Some(snapshot.generation.id);
    report.revision = snapshot.generation.revision.clone();
    report.coverage.indexed_files = snapshot.generation.file_count;
    if let Err(error) = check_revision(workspace, snapshot, request) {
        return Ok(Err(error));
    }
    if snapshot.generation.file_count > FILE_CAP {
        report.truncation.note("file_cap");
        report.worktree_notice = crate::WorktreeCheck::incomplete().notice();
        report.freshness = if workspace.revision == snapshot.generation.revision {
            Freshness::Partial
        } else {
            Freshness::Stale
        };
    } else {
        if let Err(error) =
            check_freshness(workspace, snapshot, request.strict, deadline, &mut report)
        {
            return Ok(Err(error.into()));
        }
        if !request.strict
            || report.coverage.workspace_checked && report.freshness != Freshness::Stale
        {
            scan::collect(workspace, snapshot, request, deadline, &mut report)?;
        }
    }
    if request.strict
        && (!report.coverage.workspace_checked || report.freshness == Freshness::Stale)
    {
        return Ok(Err(ArchitectureError::StaleIndex));
    }
    if request.strict && report.coverage.missing_extractions > 0 {
        return Ok(Err(SearchError::MissingExtractions(
            report.coverage.missing_extractions,
        )
        .into()));
    }
    if report.freshness == Freshness::Partial {
        report.partial_reasons = partial_reasons(snapshot, &report);
    }
    Ok(Ok(report))
}

fn check_revision(
    workspace: &Workspace,
    snapshot: &CallSnapshot<'_>,
    request: &ArchitectureRequest,
) -> Result<(), ArchitectureError> {
    if let Some(rev) = &request.rev {
        let tree = BaseTree::resolve(workspace, rev).map_err(ArchitectureError::Revision)?;
        if Some(&tree.revision) != snapshot.generation.revision.as_ref() {
            return Err(ArchitectureError::RevisionUnavailable);
        }
    }
    Ok(())
}

fn check_freshness(
    workspace: &Workspace,
    snapshot: &CallSnapshot<'_>,
    strict: bool,
    deadline: Deadline,
    report: &mut ArchitectureReport,
) -> Result<(), SearchError> {
    for counts in snapshot.coverage.values() {
        report.coverage.missing_extractions += counts.missing();
        report.coverage.partial_extractions += counts.partial + counts.failed;
    }
    let drift = crate::WorktreeCheck::compare(
        workspace,
        &snapshot.generation,
        &snapshot.files,
        deadline.remaining(),
        |_| true,
    );
    drift.enforce(strict)?;
    report.worktree_notice = drift.notice();
    report.freshness = drift.freshness(if workspace.revision != snapshot.generation.revision {
        Freshness::Stale
    } else {
        Freshness::Partial
    });
    if drift.complete() && report.freshness != Freshness::Stale {
        // Preserve architecture's stronger verification of the published source bytes.
        verify(workspace, snapshot, deadline, report);
    } else if !drift.complete() {
        report.truncation.note(if deadline.expired() {
            "query_timeout"
        } else {
            "workspace_coverage"
        });
    }
    Ok(())
}

fn verify(
    workspace: &Workspace,
    snapshot: &CallSnapshot<'_>,
    deadline: Deadline,
    report: &mut ArchitectureReport,
) {
    let mut remaining = VERIFY_BYTES;
    let mut buffer = Vec::new();
    let mut unstable = false;
    for file in &snapshot.files {
        if deadline.expired() {
            report.truncation.note("query_timeout");
            return;
        }
        if let Some(hash) = file.content_hash {
            let Some(budget) = remaining.checked_sub(file.size + 1) else {
                report.truncation.note("verification_byte_cap");
                return;
            };
            remaining = budget;
            if !read_verified(&workspace.root, file, &hash, &mut buffer) {
                report.freshness = Freshness::Stale;
                return;
            }
        } else {
            use rhumbly_store::FileState;
            let stamp = rhumbly_workspace::stat_regular_file(&workspace.root, &file.path)
                .ok()
                .flatten()
                .and_then(|metadata| rhumbly_workspace::stamps(&metadata).ok());
            if stamp != Some((file.size, file.mtime_ns)) {
                report.freshness = Freshness::Stale;
                return;
            }
            unstable |= file.file_state == FileState::Unstable;
        }
    }
    report.coverage.workspace_checked = !unstable;
    if report.freshness != Freshness::Stale
        && !unstable
        && report.coverage.missing_extractions + report.coverage.partial_extractions == 0
    {
        report.freshness = Freshness::Fresh;
    }
}

fn partial_reasons(
    snapshot: &CallSnapshot<'_>,
    report: &ArchitectureReport,
) -> Vec<CoverageReason> {
    let mut reasons = Vec::new();
    for counts in snapshot.coverage.values() {
        for (reason, paths) in [
            ("partial extraction", &counts.partial_paths),
            ("failed extraction", &counts.failed_paths),
            ("missing extraction", &counts.missing_paths),
        ] {
            for path in paths {
                note(&mut reasons, reason, Some(path));
            }
        }
    }
    for reason in &report.truncation.reasons {
        note(&mut reasons, reason, None);
    }
    if reasons.is_empty() {
        note(&mut reasons, "workspace verification incomplete", None);
    }
    reasons
}
