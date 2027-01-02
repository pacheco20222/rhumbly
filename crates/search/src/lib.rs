//! Lexical, path and AST search over the pinned published index generation (FR-02, FR-11).
//!
//! Content hits are grounded: each candidate file is re-read and its BLAKE3 digest
//! compared with the stored one, so hits from edited files are never returned.
//! Files added since the last index are not searched; `rhumbly status` reports them.
//!
//! The byte budget bounds the results as the requested [`BudgetFormat`] prints them, using
//! [`result_cost`], a per-result upper bound.
//! Once the limit or budget is reached no further files are read.
#![forbid(unsafe_code)]

pub mod application;
mod ast;
mod budget;
pub mod calls;
pub mod cross_repo;
pub use cross_repo::cross_repo;
mod content;
mod coverage_reason;
mod deadline;
mod freshness;
pub use freshness::{NO_INDEX_NOTICE, WorktreeCheck};
pub mod export;
mod grounding;
pub mod impact;
pub mod implementations;
mod knowledge;
mod matcher;
mod path;
pub mod query;
mod sink;
mod snippet;
pub mod symbols;
mod tooling;
mod types;
pub use coverage_reason::CoverageReason;
mod verified;
pub mod words;

pub use application::{ApplicationRequest, ApplicationResponse, application};
pub use budget::{BudgetFormat, result_cost};
pub use calls::architecture;
pub use grounding::read_verified;
pub use knowledge::{
    CitationTarget, KnowledgeKind, KnowledgeRequest, KnowledgeResponse, KnowledgeResult, knowledge,
};
pub use path::compile_glob as compile_path_filter;
pub use snippet::prefix_within;
pub use types::{
    Coverage, HitKind, Provenance, SearchError, SearchHit, SearchMode, SearchReport, SearchRequest,
    Skipped, Snippet, Truncation, TruncationReason,
};
pub use verified::VerifiedFiles;

use budget::Collector;
use deadline::Deadline;
use rhumbly_core::Freshness;
use rhumbly_index::{PublishedState, read_published};
use std::{path::Path, time::Duration};

/// Default maximum number of results.
pub const DEFAULT_LIMIT: usize = 50;
/// Largest accepted result limit.
pub const MAX_LIMIT: usize = 10_000;
/// Default output budget in bytes.
pub const DEFAULT_BUDGET_BYTES: usize = 16_384;
/// Largest accepted output budget in bytes.
pub const MAX_BUDGET_BYTES: usize = 1_048_576;
/// Default wall-clock limit for a read query.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest wall-clock limit the CLI accepts, in seconds.
pub const MAX_TIMEOUT_SECS: u64 = 300;
/// Longest accepted pattern in bytes.
pub const MAX_PATTERN_BYTES: usize = 4096;
/// Most stale paths listed in a report.
const STALE_EXAMPLE_LIMIT: usize = 20;
/// Extractor label on content hits.
pub const LEXICAL_EXTRACTOR: &str = "rhumbly.lexical/1";
/// Extractor label on path hits.
pub const PATH_EXTRACTOR: &str = "rhumbly.path/1";

/// Searches the published generation of the workspace discovered from `start`.
/// Opens the index read-only and never writes.
pub fn search(start: &Path, request: &SearchRequest) -> Result<SearchReport, SearchError> {
    search_inner(start, request, None, None)
}

/// Performs a constituent search of a context query that already checked its pinned generation.
pub fn search_in_context(
    start: &Path,
    request: &SearchRequest,
    generation: rhumbly_store::GenerationId,
    language: Option<rhumbly_core::Language>,
) -> Result<SearchReport, SearchError> {
    search_inner(start, request, Some(generation), language)
}

fn search_inner(
    start: &Path,
    request: &SearchRequest,
    checked: Option<rhumbly_store::GenerationId>,
    context_language: Option<rhumbly_core::Language>,
) -> Result<SearchReport, SearchError> {
    validate(request)?;
    let deadline = Deadline::after(request.timeout);
    let ast = match request.mode {
        SearchMode::Ast => Some(ast::AstSearch::compile(request)?),
        _ if request.language.is_some() => {
            return Err(SearchError::AstFiltersRequireMode);
        }
        _ => None,
    };
    let path = request
        .path
        .as_deref()
        .map(path::compile_glob)
        .transpose()?;
    let content_matcher = match request.mode {
        SearchMode::Path | SearchMode::Ast => None,
        _ => Some(matcher::content_matcher(request)?),
    };
    let (workspace, (generation, mut files)) = match read_published(start)? {
        PublishedState::Available {
            workspace,
            snapshot,
        } => (workspace, snapshot),
        PublishedState::Unavailable(_) => return Err(SearchError::NoPublishedIndex),
        PublishedState::RootMismatch { index_dir, .. } => {
            return Err(SearchError::RootMismatch(index_dir));
        }
    };
    if let Some(language) = context_language {
        files.retain(|file| freshness::structural(&file.path, Some(language)));
    }
    let drift =
        WorktreeCheck::unless_checked(checked, &workspace, &generation, &files, deadline, |file| {
            path.as_ref().is_none_or(|filter| filter.matches(file))
                && (request.mode != SearchMode::Ast
                    || freshness::structural(file, request.language))
                && context_language.is_none_or(|lang| freshness::structural(file, Some(lang)))
        });
    drift.enforce(request.strict)?;
    let unmatched_path = path.and_then(|path| {
        files.retain(|record| path.matches(&record.path));
        files.is_empty().then(|| path.original().to_owned())
    });
    let mut collector = Collector::new(request.format, request.limit, request.budget_bytes);
    let mut skipped = Skipped::default();
    let revision = generation.revision.as_ref();
    let mut coverage = Coverage::default();
    // Agent tooling folders come last, so that their copies and notes do not fill the limit.
    for files in tooling::last(files) {
        if matches!(request.mode, SearchMode::Auto | SearchMode::Path) {
            path::collect(
                &workspace.root,
                revision,
                &files,
                request,
                &mut collector,
                &mut skipped,
                deadline,
            );
        }
        let scanned = match (&ast, &content_matcher) {
            (Some(ast), _) => ast.scan(
                &workspace.root,
                revision,
                &files,
                &mut collector,
                &mut skipped,
                deadline,
            )?,
            (_, Some(matcher)) => content::scan(
                &workspace.root,
                revision,
                &files,
                matcher,
                &mut collector,
                &mut skipped,
                deadline,
            )?,
            _ => Coverage::default(),
        };
        coverage.examined_files += scanned.examined_files;
        coverage.unexamined_files += scanned.unexamined_files;
    }
    if request.strict && skipped.stale_files > 0 {
        return Err(SearchError::Stale(skipped.stale_files));
    }
    let collected = collector.finish(coverage.unexamined_files);
    Ok(SearchReport {
        generation: generation.id,
        revision: generation.revision,
        freshness: drift.freshness(if skipped.stale_files > 0 {
            Freshness::Stale
        } else {
            Freshness::Fresh
        }),
        worktree_notice: drift.notice(),
        hits: collected.hits,
        truncation: collected.truncation,
        coverage,
        first_result_cost: collected.first_rejected_cost,
        budget_used: collected.used,
        skipped,
        unmatched_path,
    })
}

fn validate(request: &SearchRequest) -> Result<(), SearchError> {
    if request.pattern.is_empty() {
        return Err(SearchError::EmptyPattern);
    }
    if request.pattern.len() > MAX_PATTERN_BYTES {
        return Err(SearchError::PatternTooLong);
    }
    validate_bounds(request.limit, request.budget_bytes)
}

fn validate_bounds(limit: usize, budget: usize) -> Result<(), SearchError> {
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(SearchError::LimitOutOfRange);
    }
    if !(1..=MAX_BUDGET_BYTES).contains(&budget) {
        return Err(SearchError::BudgetOutOfRange);
    }
    Ok(())
}

#[cfg(test)]
mod search_filter_tests {
    use super::*;

    #[test]
    fn lexical_path_glob_is_validated_before_workspace_lookup() {
        let mut request = SearchRequest {
            pattern: "pattern".into(),
            mode: SearchMode::Literal,
            path: Some("/outside/**/*.cs".into()),
            language: None,
            ignore_case: false,
            limit: 1,
            budget_bytes: 1_024,
            format: BudgetFormat::Compact,
            strict: false,
            timeout: std::time::Duration::from_secs(1),
        };
        assert!(matches!(
            search(Path::new("."), &request),
            Err(SearchError::InvalidPathGlob)
        ));
        request.language = Some(rhumbly_core::Language::CSharp);
        assert!(matches!(
            search(Path::new("."), &request),
            Err(SearchError::AstFiltersRequireMode)
        ));
    }
}
