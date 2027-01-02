use super::{AffectedContract, ContractChange, TestRecommendation};
use rhumbly_core::{
    ByteRange, Certainty, ContentHash, Freshness, RelativePath, Revision, SymbolKind,
};
use serde::Serialize;
use std::{borrow::Cow, collections::BTreeSet};

mod budget;
mod collect;
mod gaps;
mod notice;
#[cfg(test)]
mod tests;
pub(super) use budget::Presentation;
use gaps::{added_or_deleted, file_set_incomplete, rename_gap};
pub(super) const MAX_EVIDENCE_BYTES: usize = 16 * 1024 * 1024;

pub const SCHEMA: &str = "rhumbly.impact.v2";
/// A comparison of every tracked file found no change.
pub const NO_CHANGES: &str = "no_changes";
/// No compared file changed, but symlinks or some tracked files were not compared.
pub const FILES_NOT_COMPARED: &str = "files_not_compared";

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Modified,
    Deleted,
    Unreadable,
    Unsupported,
}

impl Change {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
            Self::Unreadable => "unreadable",
            Self::Unsupported => "unsupported",
        }
    }
}

#[derive(Clone, Copy, Serialize)]
pub struct Range {
    pub start: u64,
    pub end: u64,
}

impl From<ByteRange> for Range {
    fn from(value: ByteRange) -> Self {
        Self {
            start: value.start(),
            end: value.end(),
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Evidence {
    pub revision: String,
    pub file_hash: String,
    pub byte_range: Range,
    pub extractor: String,
    pub certainty: Certainty,
}

impl Evidence {
    pub(super) fn new(
        revision: &str,
        hash: ContentHash,
        range: ByteRange,
        extractor: &str,
    ) -> Self {
        Self {
            revision: revision.to_owned(),
            file_hash: hash.to_string(),
            byte_range: range.into(),
            extractor: extractor.to_owned(),
            certainty: Certainty::Explicit,
        }
    }
}

#[derive(Serialize)]
pub struct Hunk {
    pub before: Range,
    pub after: Range,
}

#[derive(Serialize)]
pub struct FileChange {
    pub path: RelativePath,
    pub kind: Change,
    pub before: Option<Evidence>,
    pub after: Option<Evidence>,
    pub binary: bool,
    pub hunks: Vec<Hunk>,
    /// Not in the Git index.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub untracked: bool,
}

#[derive(Clone, Serialize)]
pub struct Definition {
    pub path: RelativePath,
    pub name: String,
    pub qualified_name: String,
    pub symbol_kind: SymbolKind,
    pub language: &'static str,
    pub provenance: Evidence,
}

#[derive(Clone, Serialize)]
pub struct SymbolChange {
    pub kind: Change,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contract_change: Option<ContractChange>,
    #[serde(flatten)]
    pub definition: Definition,
    pub context: Option<Definition>,
}

#[derive(Clone, Serialize)]
pub struct Link {
    pub path: RelativePath,
    pub name: String,
    pub caller: Option<Definition>,
    pub target: Definition,
    pub site: Evidence,
    pub certainty: Certainty,
    pub resolver: Cow<'static, str>,
}

#[derive(Clone, Serialize)]
pub struct ImpactPath {
    pub changed_symbol: SymbolChange,
    pub links: Vec<Link>,
    pub certainty: Certainty,
}

#[derive(Clone, Serialize)]
pub struct Dependent {
    pub key: usize,
    pub path: RelativePath,
    pub name: String,
    pub provenance: Evidence,
    pub certainty: Certainty,
    pub impact_paths: Vec<ImpactPath>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TestReason {
    Marker,
    Path,
}

#[derive(Serialize)]
pub struct ImpactTest {
    pub dependent_key: usize,
    pub reason: TestReason,
}

/// A symbol whose declared value type names a changed type. The match is a plain name, so the
/// certainty stays [`Certainty::Candidate`].
#[derive(Serialize)]
pub struct TypeUsage {
    pub path: RelativePath,
    pub name: String,
    pub qualified_name: String,
    pub symbol_kind: SymbolKind,
    pub value_type: String,
    pub provenance: Evidence,
    pub certainty: Certainty,
    pub changed_type: String,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Uncertainty {
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<&'static str>,
}

#[derive(Serialize)]
pub struct ImpactReport {
    pub schema: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    pub base_revision: Revision,
    pub generation: Option<String>,
    pub freshness: Freshness,
    pub changed_files: Vec<FileChange>,
    pub changed_symbols: Vec<SymbolChange>,
    pub affected_contracts: Vec<AffectedContract>,
    pub test_recommendation: TestRecommendation,
    pub dependents: Vec<Dependent>,
    pub tests: Vec<ImpactTest>,
    pub type_usages: Vec<TypeUsage>,
    pub uncertainty: BTreeSet<Uncertainty>,
    #[serde(skip)]
    used: usize,
    #[serde(skip)]
    pub(super) presentation: Presentation,
    #[serde(skip)]
    pub(super) omitted_dependents: usize,
    #[serde(skip)]
    pub(super) omitted_tests: usize,
    #[serde(skip)]
    budget: usize,
    #[serde(skip)]
    pub(super) limit: usize,
    #[serde(skip)]
    pub(super) depth: usize,
    /// Callers exist below `depth` and no test was found above it.
    #[serde(skip)]
    pub(super) deeper_callers: bool,
    /// File comparison stopped before every in-scope path was classified.
    #[serde(skip)]
    file_set_partial: bool,
    /// Files exist that the comparison should cover and does not.
    #[serde(skip)]
    uncompared: bool,
}
