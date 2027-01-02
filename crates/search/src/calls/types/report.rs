use super::{
    BaseDeclarations, CallResults, DefinitionCount, PathEndpoint, TextReference, UnlinkedCalls,
};
use crate::{
    Skipped,
    symbols::{LanguageCoverage, SymbolHit},
};
use rhumbly_core::{Freshness, Language, Revision, SymbolKind};
use rhumbly_index::GenerationId;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

/// Results and coverage taken from a single pinned generation.
pub struct CallReport {
    /// Pinned generation.
    pub generation: GenerationId,
    /// Git revision at indexing time.
    pub revision: Option<Revision>,
    /// `Partial` when coverage is incomplete or a file was excluded, otherwise `Fresh`.
    pub freshness: Freshness,
    /// Notice about scoped worktree freshness.
    pub worktree_notice: Option<String>,
    /// Definitions matched by the query for callers and callees.
    pub roots: Vec<SymbolHit>,
    /// Operation results.
    pub results: CallResults,
    /// Whole-identifier lines, separate from call references.
    pub text_matches: Vec<TextReference>,
    /// Declarations of the queried method on base types matched by name. Their callers may run it.
    pub base_declarations: BaseDeclarations,
    /// Queries confirmed to have no matching indexed definition.
    pub unknown_names: Vec<String>,
    /// Ambiguous path endpoints, in source-to-destination order.
    pub endpoints: Vec<PathEndpoint>,
    /// Calls of the queried method name that callers and paths leave out.
    pub unlinked_calls: UnlinkedCalls,
    /// Calls of a queried name that `callers` did not link and that no evidence ties to another
    /// definition, without the unknown receivers counted in `unlinked_calls`.
    pub calls_not_linked: DefinitionCount,
    /// The queried name is a type with no caller link. A type is not called.
    pub uncalled_type: Option<SymbolKind>,
    /// Per-language extraction coverage.
    pub coverage: BTreeMap<Language, LanguageCoverage>,
    /// Published files in scope without an extraction attempt.
    pub missing_extractions: usize,
    /// In-scope files whose current extraction is partial.
    pub partial_extractions: usize,
    /// Skipped and stale evidence.
    pub skipped: Skipped,
    /// Primary reason the command stopped or omitted candidates.
    pub truncation_reason: Option<&'static str>,
    /// Known omitted results, a lower bound when truncated.
    pub omitted_results: usize,
    /// Returned and omitted results together.
    pub total_results: DefinitionCount,
    /// Targets the budget dropped from returned results.
    pub cut_targets: usize,
    /// Matched definitions the budget has no room for. Their calls are not in `total_results`.
    pub cut_roots: usize,
    /// Extractions whose content has more published paths than one lookup expands.
    pub omitted_paths: usize,
    /// All limits reached while building the report.
    pub truncation_reasons: BTreeSet<&'static str>,
    /// Nodes found at the last requested depth were not expanded. Not a truncation, and not
    /// proof that they have callers.
    pub frontier_unexpanded: bool,
    /// Conservative byte charge for results and root definitions.
    pub budget_used: usize,
    /// Directory to delete and rebuild if derived index entries are invalid.
    pub index_dir: PathBuf,
}
