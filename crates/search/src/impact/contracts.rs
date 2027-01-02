use super::{Change, Definition, Evidence};
use rhumbly_adapters::ContractShape;
use rhumbly_core::RelativePath;
use rhumbly_workspace::git::lf_line_endings;
use serde::Serialize;
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractChange {
    SignatureChanged,
    ContractRemoved,
    ContractAdded,
    VisibilityChanged,
    BodyOnly,
}

impl ContractChange {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SignatureChanged => "signature_changed",
            Self::ContractRemoved => "contract_removed",
            Self::ContractAdded => "contract_added",
            Self::VisibilityChanged => "visibility_changed",
            Self::BodyOnly => "body_only",
        }
    }
}

#[derive(Serialize)]
pub struct AffectedContract {
    pub symbol: String,
    pub kind: ContractChange,
    pub change: Change,
    pub path: RelativePath,
    #[serde(flatten)]
    pub evidence: Evidence,
}

impl AffectedContract {
    pub(super) fn new(definition: &Definition, kind: ContractChange, change: Change) -> Self {
        Self {
            symbol: definition.qualified_name.clone(),
            kind,
            change,
            path: definition.path.clone(),
            evidence: definition.provenance.clone(),
        }
    }
}

pub(super) fn classify(
    change: Change,
    before: Option<&ContractShape>,
    after: Option<&ContractShape>,
    source: (&[u8], &[u8]),
    crlf_checkout: bool,
) -> Option<ContractChange> {
    match (change, before, after) {
        (Change::Added, _, Some(after)) if after.surface => Some(ContractChange::ContractAdded),
        (Change::Deleted, Some(before), _) if before.surface => {
            Some(ContractChange::ContractRemoved)
        }
        (Change::Modified, Some(before), Some(after)) => {
            modified(before, after, source, crlf_checkout)
        }
        _ => None,
    }
}

fn modified(
    before: &ContractShape,
    after: &ContractShape,
    (old, new): (&[u8], &[u8]),
    crlf_checkout: bool,
) -> Option<ContractChange> {
    let surface = before.surface || after.surface;
    let old_body = before.body.clone().and_then(|range| old.get(range));
    let new_body = after.body.clone().and_then(|range| new.get(range));
    let normalize = |body| {
        if crlf_checkout {
            lf_line_endings(body)
        } else {
            Cow::Borrowed(body)
        }
    };
    let initializers_changed = before.initializers.len() != after.initializers.len()
        || before
            .initializers
            .iter()
            .zip(&after.initializers)
            .any(|(old_range, new_range)| {
                old.get(old_range.clone()) != new.get(new_range.clone()).map(normalize).as_deref()
            });
    if surface && before.visibility != after.visibility {
        Some(ContractChange::VisibilityChanged)
    } else if before.signature != after.signature || before.required_member != after.required_member
    {
        surface.then_some(ContractChange::SignatureChanged)
    } else if initializers_changed || old_body != new_body.map(normalize).as_deref() {
        Some(ContractChange::BodyOnly)
    } else {
        None
    }
}
