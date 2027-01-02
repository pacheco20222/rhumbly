use crate::{BudgetFormat, MAX_BUDGET_BYTES, MAX_LIMIT, STALE_EXAMPLE_LIMIT};
use rhumbly_core::{
    ByteRange, Certainty, ContentHash, Freshness, Language, RelativePath, Revision,
};
use rhumbly_index::IndexError;
use rhumbly_store::GenerationId;
use std::{io, path::PathBuf, time::Duration};
use thiserror::Error;

/// How the pattern is interpreted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchMode {
    /// Path substring hits first, then literal content hits. Never interprets regex.
    Auto,
    /// Escaped content search.
    Literal,
    /// Rust regex syntax content search. Matches never span lines: patterns that
    /// can match a newline are rejected. Empty matches are ignored.
    Regex,
    /// Substring match on relative paths without reading files. Case folding uses
    /// `str::to_lowercase`, which differs from regex case folding for some Unicode.
    Path,
    /// Tree-sitter S-expression matching.
    Ast,
}

impl SearchMode {
    /// Returns the stable wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Literal => "literal",
            Self::Regex => "regex",
            Self::Path => "path",
            Self::Ast => "ast",
        }
    }
}

/// A search over the published generation.
#[derive(Clone, Debug)]
pub struct SearchRequest {
    /// Text, regex, path fragment, or Tree-sitter query to find.
    pub pattern: String,
    /// How to interpret the pattern.
    pub mode: SearchMode,
    /// Grammar for AST search. Required in AST mode.
    pub language: Option<Language>,
    /// Optional repository-relative glob for any search mode.
    pub path: Option<String>,
    /// Match case-insensitively.
    pub ignore_case: bool,
    /// Maximum number of results, at most [`MAX_LIMIT`].
    pub limit: usize,
    /// Hard output budget in bytes, at most [`MAX_BUDGET_BYTES`].
    pub budget_bytes: usize,
    /// Output format the budget is charged for.
    pub format: BudgetFormat,
    /// Refuse to return anything when an examined file or path candidate is stale.
    /// Results always come from verified files either way.
    pub strict: bool,
    /// Wall-clock limit. When it passes, the search stops and reports `query_timeout`.
    pub timeout: Duration,
}

/// Whether a hit names a path or a content match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitKind {
    /// A path substring hit.
    Path,
    /// A content match.
    Content,
}

impl HitKind {
    /// Returns the stable wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Content => "content",
        }
    }
}

/// Where a hit came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provenance {
    /// Git revision of the published generation.
    pub revision: Option<Revision>,
    /// Stored digest of the file; absent for path hits on unhashed files.
    pub file_hash: Option<ContentHash>,
    /// Producer of the hit. Path hits (`rhumbly.path/1`) are verified against file
    /// metadata (size and mtime), not content; content hits are verified by digest.
    pub extractor: &'static str,
    /// Evidence class.
    pub certainty: Certainty,
}

/// The matched line, capped at 400 bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snippet {
    /// Valid UTF-8 text without a trailing newline.
    pub text: String,
    /// Whether the line was cut to fit.
    pub truncated: bool,
}

/// One result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// Path or content hit.
    pub kind: HitKind,
    /// Workspace-relative path.
    pub path: RelativePath,
    /// One-based line of a content hit.
    pub line: Option<u64>,
    /// One-based byte column of the match within its line.
    pub column: Option<u64>,
    /// Absolute byte offsets of the match in the file.
    pub byte_range: Option<ByteRange>,
    /// The matched line of a content hit.
    pub snippet: Option<Snippet>,
    /// Origin of the hit.
    pub provenance: Provenance,
}

/// Why results were cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TruncationReason {
    /// The pinned symbol lookup reached its candidate cap.
    CandidateCap,
    /// The byte budget was reached.
    Budget,
    /// The result limit was reached.
    Limit,
    /// The wall-clock deadline passed before the query finished.
    QueryTimeout,
}

impl TruncationReason {
    /// Returns the stable wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Budget => "budget",
            Self::CandidateCap => "candidate_cap",
            Self::Limit => "limit",
            Self::QueryTimeout => "query_timeout",
        }
    }
}

/// How much was left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Truncation {
    /// Set when results were cut.
    pub reason: Option<TruncationReason>,
    /// Matches seen but not returned.
    pub omitted_results: usize,
    /// Whether scanning stopped early, so more matches may exist.
    pub omitted_is_lower_bound: bool,
}

/// How much of the generation a search read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Coverage {
    /// Hashed files read and checked against their digest.
    pub examined_files: usize,
    /// Hashed files never read because the result limit or budget closed the search.
    pub unexamined_files: usize,
}

/// Files and matches left out of the results.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Skipped {
    /// Examined files or path candidates that no longer match the index. They are
    /// excluded from results.
    pub stale_files: usize,
    /// First stale paths.
    pub stale_paths: Vec<RelativePath>,
    /// Grounding rejected a stored definition that disagrees with indexed bytes.
    pub invalid_index_entries: usize,
    /// Oversized files, never read.
    pub oversized: usize,
    /// Files recorded as unstable, never read.
    pub unstable: usize,
    /// Files containing NUL bytes.
    pub binary_files: usize,
    /// Matches on lines that are not valid UTF-8.
    pub non_utf8_matches: usize,
}

impl Skipped {
    pub(crate) fn note_stale(&mut self, path: &RelativePath) {
        self.stale_files += 1;
        if self.stale_paths.len() < STALE_EXAMPLE_LIMIT {
            self.stale_paths.push(path.clone());
        }
    }
}

/// Results and the generation they came from.
#[derive(Debug)]
pub struct SearchReport {
    /// Pinned generation.
    pub generation: GenerationId,
    /// Git revision at indexing time.
    pub revision: Option<Revision>,
    /// Freshness of the pinned generation in query scope.
    pub freshness: Freshness,
    /// Results in deterministic order.
    pub hits: Vec<SearchHit>,
    /// Truncation summary.
    pub truncation: Truncation,
    /// How many hashed files were read.
    pub coverage: Coverage,
    /// Cost of the first result when the budget was too small to admit any.
    pub first_result_cost: Option<usize>,
    /// Bytes charged to returned results.
    pub budget_used: usize,
    /// Skipped files and matches.
    pub skipped: Skipped,
    /// Original path filter, when no indexed file matched.
    pub unmatched_path: Option<String>,
    /// Notice about scoped worktree freshness.
    pub worktree_notice: Option<String>,
}

/// A search could not run.
#[derive(Debug, Error)]
pub enum SearchError {
    /// Discovery or reading the index failed.
    #[error("index operation failed")]
    Index(#[from] IndexError),
    /// There is no published generation to search.
    #[error("no published index; run `rhumbly index`")]
    NoPublishedIndex,
    /// The index belongs to another canonical workspace root.
    #[error(
        "index belongs to another workspace root; delete {} and run `rhumbly init`",
        rhumbly_core::simplified(.0).display()
    )]
    RootMismatch(PathBuf),
    /// The pattern is longer than [`crate::MAX_PATTERN_BYTES`].
    #[error("search pattern exceeds {} bytes", crate::MAX_PATTERN_BYTES)]
    PatternTooLong,
    /// The pattern is empty.
    #[error("search pattern is empty")]
    EmptyPattern,
    /// The result limit is zero or above the maximum.
    #[error("limit must be between 1 and {MAX_LIMIT}")]
    LimitOutOfRange,
    /// The budget is zero or above the maximum.
    #[error("budget must be between 1 and {MAX_BUDGET_BYTES} bytes")]
    BudgetOutOfRange,
    /// The file extension has no document symbol extractor.
    #[error("outline path has no supported source language")]
    UnsupportedOutlineLanguage,
    /// The path was absent from the pinned generation.
    #[error("outline path is absent from the published index")]
    OutlinePathMissing,
    /// The indexed file has no usable hash.
    #[error("outline path has no verified content hash")]
    OutlinePathUnverified,
    /// A symbol query contains an empty name or segment.
    #[error("invalid symbol query; expected a name or a qualified name")]
    InvalidSymbolQuery,
    /// Depth outside the supported caller traversal range.
    #[error(
        "caller depth must be between 1 and {}",
        crate::calls::MAX_CALLERS_DEPTH
    )]
    InvalidCallDepth,
    /// Depth outside the supported path traversal range.
    #[error("path depth must be between 1 and {}", crate::calls::MAX_PATH_DEPTH)]
    InvalidPathDepth,
    /// Depth outside the implementation traversal range.
    #[error("implementation depth must be between 1 and 8")]
    InvalidImplementationDepth,
    /// The requested revision is unavailable to this worktree query.
    #[error(
        "published revision is stale or requested revision is unavailable; run `rhumbly index`"
    )]
    ImplementationRevisionUnavailable,
    /// A traversal query had no matching definition.
    #[error("no matching definition in the published index")]
    NoCallDefinition,
    /// Strict symbol lookup requires an extraction attempt for all in-scope files.
    #[error("missing extractions for {0} indexed files; run `rhumbly index`")]
    MissingExtractions(usize),
    /// The pattern is not valid for the mode.
    #[error("invalid search pattern")]
    InvalidPattern(#[source] grep_regex::Error),
    /// AST mode requires a grammar.
    #[error(
        "AST search requires --language (rust, csharp, php, typescript, javascript, python, or go)"
    )]
    AstLanguageRequired,
    /// Selecting a grammar requires AST search.
    #[error("--language requires --mode ast")]
    AstFiltersRequireMode,
    /// AST matching is grammar-driven.
    #[error("--ignore-case is unavailable in AST mode")]
    AstIgnoreCase,
    /// The AST query did not compile.
    #[error(transparent)]
    AstQuery(#[from] rhumbly_adapters::AstQueryError),
    /// AST parsing failed.
    #[error(transparent)]
    AstExecution(#[from] rhumbly_adapters::AdapterError),
    /// The path glob is invalid or exceeds the pattern bound.
    #[error("invalid path glob (maximum {} bytes)", crate::MAX_PATTERN_BYTES)]
    InvalidPathGlob,
    /// Strict mode refused stale results.
    #[error("index is stale for {0} files; run `rhumbly index`")]
    Stale(usize),
    /// The scoped worktree comparison could not finish.
    #[error("worktree freshness check was incomplete; retry with more time or run `rhumbly index`")]
    FreshnessUnverified,
    /// The published generation was indexed at a different HEAD.
    #[error("published index revision is stale; run `rhumbly index`")]
    KnowledgeRevisionStale,
    /// The application adapter filter did not match a published adapter ID.
    #[error("unknown application adapter; use a versioned adapter ID")]
    UnknownAppAdapter,
    /// The application category filter was unrecognized.
    #[error("unknown application fact category")]
    UnknownAppCategory,
    /// The published snapshot describes a different HEAD.
    #[error("index is stale: Git revision changed; run `rhumbly index`")]
    AppRevisionChanged,
    /// The worktree revision changed after publication.
    #[error("published index revision is stale; run `rhumbly index`")]
    StaleRevision,
    /// The selected revision is not the pinned published revision.
    #[error("requested revision is not the published revision")]
    RevisionUnavailable,
    /// The allotted time or scan budget did not permit verification.
    #[error("dependency scan could not verify the snapshot within its limits")]
    DependencyScanIncomplete,
    /// The requested timeout is outside the supported range.
    #[error(
        "timeout must be positive and at most {} seconds",
        crate::MAX_TIMEOUT_SECS
    )]
    TimeoutOutOfRange,
    /// The line searcher failed.
    #[error("content search failed")]
    Searcher(#[source] io::Error),
}
