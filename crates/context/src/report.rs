use crate::{Channel, Evidence, Term};
use rhumbly_core::{
    ByteRange, Certainty, ContentHash, Freshness, RelativePath, Revision, SymbolKind,
};
use rhumbly_index::GenerationId;
use rhumbly_search::Skipped;
use std::{collections::BTreeMap, path::PathBuf};

/// What an item's bytes are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitKind {
    /// A definition range.
    Definition,
    /// A line window around a match that no definition encloses, or that is too large to show.
    Window,
    /// A file.
    File,
}

impl UnitKind {
    /// Returns the stable wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Definition => "definition",
            Self::Window => "window",
            Self::File => "file",
        }
    }
}

/// How much of the unit the item text shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// The whole unit.
    Full,
    /// The first line or lines of a large definition, up to its opening brace.
    Signature,
    /// A line window around a match.
    Window,
    /// The first lines of a large file.
    FileHead,
}

impl View {
    /// Returns the stable wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Signature => "signature",
            Self::Window => "window",
            Self::FileHead => "file_head",
        }
    }
}

/// The definition an item shows or sits inside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemSymbol {
    /// Definition kind.
    pub kind: SymbolKind,
    /// Dot-qualified name.
    pub qualified_name: String,
}

/// Source evidence for an item's bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemProvenance {
    /// Git revision of the published generation.
    pub revision: Option<Revision>,
    /// Digest of the file the bytes were cut from.
    pub file_hash: ContentHash,
    /// Producer of the unit's range.
    pub extractor: String,
    /// Always `explicit`: the bytes are source facts. Relationship certainty is in `evidence`.
    pub certainty: Certainty,
}

/// One packed, source-grounded unit of context.
#[derive(Clone, Debug)]
pub struct ContextItem {
    /// One-based position in score order among emitted items.
    pub rank: usize,
    /// Repository-relative path.
    pub path: RelativePath,
    /// Bytes shown in `text`. The handle names the whole unit, which `view` may exceed.
    pub byte_range: ByteRange,
    /// One-based line where `byte_range` starts.
    pub line: u64,
    /// How much of the unit `text` shows.
    pub view: View,
    /// What the unit is.
    pub unit_kind: UnitKind,
    /// The definition shown, or enclosing a window.
    pub symbol: Option<ItemSymbol>,
    /// Hash-verified source text of `byte_range`.
    pub text: String,
    /// Reciprocal-rank-fusion score after boost and penalties, rounded to 6 decimals.
    pub score: f64,
    /// Why the unit was selected.
    pub evidence: Vec<Evidence>,
    /// Source evidence.
    pub provenance: ItemProvenance,
    /// Handle for `rhumbly expand`, absent when it would exceed the handle size limit.
    pub handle: Option<String>,
}

/// Why a unit was left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OmissionReason {
    /// The unit did not fit the remaining byte budget.
    Budget,
    /// The item limit was reached.
    Limit,
}

impl OmissionReason {
    /// Returns the stable wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Budget => "budget",
            Self::Limit => "limit",
        }
    }
}

/// A scored unit that was not emitted.
#[derive(Clone, Debug)]
pub struct Omission {
    /// Repository-relative path.
    pub path: RelativePath,
    /// Whole unit range.
    pub byte_range: ByteRange,
    /// Fusion score.
    pub score: f64,
    /// Why it was left out.
    pub reason: OmissionReason,
    /// Handle for `rhumbly expand`, absent when it would exceed the handle size limit.
    pub handle: Option<String>,
}

/// What packing and the deadline left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextTruncation {
    /// The first of `reasons` by fixed precedence.
    pub reason: Option<&'static str>,
    /// Every reason output was cut or incomplete, in precedence order: `limit`, `budget`,
    /// `query_timeout`, `term_cap`, `channel_cap`.
    pub reasons: Vec<&'static str>,
    /// Units scored but not emitted.
    pub omitted_units: usize,
    /// Counts for all scored omissions, including entries outside the detail list.
    pub omitted_by_reason: BTreeMap<&'static str, usize>,
    /// A cap or the deadline stopped candidate gathering, so more units may exist.
    pub omitted_is_lower_bound: bool,
}

/// Candidate volume for one channel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelStats {
    /// Candidates the channel produced.
    pub candidates: usize,
    /// A per-channel cap or the deadline limited it.
    pub capped: bool,
    /// Call links skipped because their name has too many definitions to be evidence.
    pub skipped_generic: usize,
}

/// How much of the index the compilation read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextCoverage {
    /// Hashed files read by the widest lexical scan.
    pub examined_files: usize,
    /// Hashed files the widest lexical scan left unread.
    pub unexamined_files: usize,
    /// In-scope files without an extraction attempt.
    pub missing_extractions: usize,
    /// In-scope files whose extraction is partial.
    pub partial_extractions: usize,
}

/// A compiled context and the generation it came from.
#[derive(Debug)]
pub struct ContextReport {
    /// Pinned generation.
    pub generation: GenerationId,
    /// Git revision of that generation.
    pub revision: Option<Revision>,
    /// Freshness of the pinned generation in query scope.
    pub freshness: Freshness,
    /// Notice about scoped worktree freshness.
    pub worktree_notice: Option<String>,
    /// Why the snapshot is partial: `stale_files`, `generation_changed`, `query_timeout`,
    /// `missing_extractions`, `partial_extractions` or `invalid_index_entries`.
    pub partial_reasons: Vec<&'static str>,
    /// Task length in bytes.
    pub text_bytes: usize,
    /// Terms the pipeline searched for.
    pub terms: Vec<Term>,
    /// More distinct terms existed than the cap kept.
    pub terms_capped: bool,
    /// Emitted items in score order.
    pub items: Vec<ContextItem>,
    /// The highest-scored omitted units.
    pub omissions: Vec<Omission>,
    /// Truncation summary.
    pub truncation: ContextTruncation,
    /// Conservative bytes charged to `items`.
    pub budget_used: usize,
    /// Per-channel candidate counts.
    pub channels: BTreeMap<Channel, ChannelStats>,
    /// Files and matches excluded.
    pub skipped: Skipped,
    /// Index coverage.
    pub coverage: ContextCoverage,
    /// Directory to delete and rebuild if derived index entries are invalid.
    pub index_dir: PathBuf,
}

/// Bytes of an expanded unit, grounded against the published generation.
#[derive(Clone, Debug)]
pub struct ExpandReport {
    /// Pinned generation, equal to the handle's.
    pub generation: GenerationId,
    /// Git revision of that generation.
    pub revision: Option<Revision>,
    /// Freshness of the pinned generation.
    pub freshness: Freshness,
    /// Notice about worktree freshness.
    pub worktree_notice: Option<String>,
    /// Repository-relative path.
    pub path: RelativePath,
    /// Range the handle names.
    pub handle_range: ByteRange,
    /// Range shown in `text`; a prefix of `handle_range` when truncated.
    pub byte_range: ByteRange,
    /// One-based line where `byte_range` starts.
    pub line: u64,
    /// Hash-verified source text.
    pub text: String,
    /// `text` is a prefix because the budget was reached.
    pub truncated: bool,
    /// Digest the bytes were verified against.
    pub file_hash: ContentHash,
    /// Conservative bytes charged to `text`.
    pub budget_used: usize,
}
