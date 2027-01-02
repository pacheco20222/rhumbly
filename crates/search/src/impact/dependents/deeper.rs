//! Whether a test could be behind a caller that `--depth` stopped at.

use crate::{
    calls::{CallResults, impact_callers},
    deadline::Deadline,
    impact::{ImpactError, ImpactReport, Presentation, overlay::Overlay},
};
use rhumbly_store::{CallDefinition, CallSnapshot};
use rhumbly_workspace::{WalkedFile, Workspace};

/// The depth that `--depth` allows at most.
pub(in crate::impact) const MAX_DEPTH: usize = 3;

pub(super) struct Search<'a, 'index> {
    pub workspace: &'a Workspace,
    pub snapshot: &'a CallSnapshot<'index>,
    pub roots: &'a [CallDefinition],
    pub depth: usize,
    pub deadline: Deadline,
    pub files: &'a [WalkedFile],
    pub overlay: &'a Overlay,
}

impl Search<'_, '_> {
    /// Looks one level further, only when `tests --affected` has nothing to list.
    pub(super) fn note(&self, output: &mut ImpactReport) -> Result<(), ImpactError> {
        if !matches!(output.presentation, Presentation::Affected(_))
            || !output.tests.is_empty()
            || output.omitted_tests > 0
            || self.depth >= MAX_DEPTH
            || self.deadline.expired()
        {
            return Ok(());
        }
        let report = impact_callers(
            self.workspace,
            self.snapshot,
            self.roots,
            self.depth + 1,
            self.deadline,
            self.files,
            self.overlay,
        )??;
        if let CallResults::Callers(groups) = report.results {
            output.deeper_callers = groups
                .iter()
                .flat_map(|group| &group.links)
                .any(|link| link.depth > self.depth);
        }
        Ok(())
    }
}
