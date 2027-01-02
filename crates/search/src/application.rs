//! Application facts extracted from hash-verified files in a pinned generation (FR-05, FR-11).

use crate::{
    DEFAULT_LIMIT, DEFAULT_TIMEOUT, Deadline, MAX_LIMIT, MAX_PATTERN_BYTES, SearchError,
    coverage_reason::note,
};
use rhumbly_adapters::application::{self as registry, AdapterDescriptor, AppCategory, AppFact};
use rhumbly_core::{ContentHash, Freshness, RelativePath, Revision};
use rhumbly_index::{PublishedState, read_published_matching_files};
use rhumbly_workspace::PathFilter;
use route_links::RouteScan;
use serde::Serialize;
use std::{path::PathBuf, time::Duration};

mod handlers;
mod route_links;
mod scan;

pub use route_links::PrefixEvidence;
pub type HandlerLocation = PrefixEvidence;

const MAX_SCAN_FILES: u32 = 20_000;

#[derive(Debug)]
pub struct ApplicationRequest {
    pub repo: PathBuf,
    /// HEAD or an exact published revision (no historical extraction).
    pub revision: Option<String>,
    pub query: Option<String>,
    /// Versioned adapter ID.
    pub adapter: Option<String>,
    pub category: Option<String>,
    pub path_prefix: Option<PathFilter>,
    pub limit: usize,
    pub strict: bool,
    pub timeout: Duration,
    /// Include unique indexed handler locations in structured output.
    pub include_handler_locations: bool,
}

impl Default for ApplicationRequest {
    fn default() -> Self {
        Self {
            repo: ".".into(),
            revision: None,
            query: None,
            adapter: None,
            category: None,
            path_prefix: None,
            limit: DEFAULT_LIMIT,
            strict: false,
            timeout: DEFAULT_TIMEOUT,
            include_handler_locations: true,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ApplicationHit {
    pub path: RelativePath,
    pub revision: Option<Revision>,
    #[serde(serialize_with = "serialize_hash")]
    pub file_hash: ContentHash,
    #[serde(skip)]
    pub line: usize,
    #[serde(flatten)]
    pub fact: AppFact,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handler_location: Option<HandlerLocation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix_source: Option<PrefixEvidence>,
}

fn serialize_hash<S: serde::Serializer>(
    hash: &ContentHash,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_str(hash)
}

#[derive(Debug, Serialize)]
pub struct ApplicationResponse {
    pub generation: Option<i64>,
    pub revision: Option<Revision>,
    pub freshness: Freshness,
    #[serde(skip)]
    pub worktree_notice: Option<String>,
    #[serde(skip)]
    pub unmatched_path: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub partial_reasons: Vec<crate::CoverageReason>,
    /// A returned route may lack its group prefix because some file could not be read.
    #[serde(skip)]
    pub(crate) hidden_prefixes: bool,
    pub facts: Vec<ApplicationHit>,
    pub adapters: Vec<AdapterDescriptor>,
    pub unsupported: &'static [&'static str],
    pub truncated: bool,
    pub stale_files: usize,
    pub incomplete_files: usize,
    pub examined_files: usize,
    pub verification: &'static str,
}

impl ApplicationResponse {
    fn unavailable() -> Self {
        Self {
            generation: None,
            revision: None,
            freshness: Freshness::Unavailable,
            worktree_notice: None,
            unmatched_path: None,
            partial_reasons: Vec::new(),
            hidden_prefixes: false,
            facts: Vec::new(),
            adapters: registry::adapters()
                .iter()
                .map(|adapter| adapter.descriptor())
                .collect(),
            unsupported: registry::UNSUPPORTED,
            truncated: false,
            stale_files: 0,
            incomplete_files: 0,
            examined_files: 0,
            verification: "indexed_application_files_in_scope",
        }
    }
}

pub fn application(request: &ApplicationRequest) -> Result<ApplicationResponse, SearchError> {
    let deadline = Deadline::after(
        request
            .timeout
            .min(Duration::from_secs(crate::MAX_TIMEOUT_SECS)),
    );
    validate(request)?;
    let mut response = ApplicationResponse::unavailable();
    let published = read_published_matching_files(
        &request.repo,
        deadline.remaining(),
        MAX_SCAN_FILES as usize + 1,
        |path| {
            request
                .path_prefix
                .as_ref()
                .is_none_or(|filter| filter.matches_str(path))
        },
        None,
    );
    let (workspace, ((generation, mut files), _)) = match published {
        Err(rhumbly_index::IndexError::Store(rhumbly_store::StoreError::Interrupted)) => {
            response.truncated = true;
            crate::WorktreeCheck::incomplete().enforce(request.strict)?;
            response.worktree_notice = crate::WorktreeCheck::incomplete().notice();
            note(&mut response.partial_reasons, "deadline", None);
            return Ok(response);
        }
        state => match state? {
            PublishedState::Available {
                workspace,
                snapshot,
            } => (workspace, snapshot),
            PublishedState::Unavailable(_) => {
                if request.strict {
                    return Err(SearchError::NoPublishedIndex);
                }
                response.worktree_notice = Some(crate::NO_INDEX_NOTICE.to_owned());
                return Ok(response);
            }
            PublishedState::RootMismatch { index_dir, .. } => {
                if request.strict {
                    return Err(SearchError::RootMismatch(index_dir));
                }
                return Ok(response);
            }
        },
    };
    if let Some(revision) = request
        .revision
        .as_deref()
        .filter(|revision| *revision != "HEAD")
        && !generation
            .revision
            .as_ref()
            .is_some_and(|value| value.as_str() == revision)
    {
        return Ok(response);
    }
    let revision_changed = generation.revision != workspace.revision;
    response.generation = Some(generation.id);
    response.revision = generation.revision.clone();
    if files.is_empty() {
        response.unmatched_path = request
            .path_prefix
            .as_ref()
            .map(|filter| filter.original().to_owned());
    }
    let capped = files.len() > MAX_SCAN_FILES as usize;
    let drift = if capped {
        crate::WorktreeCheck::incomplete()
    } else {
        crate::WorktreeCheck::compare(
            &workspace,
            &generation,
            &files,
            deadline.remaining(),
            |path| {
                request
                    .path_prefix
                    .as_ref()
                    .is_none_or(|filter| filter.matches(path))
                    && scan::selected_adapters(request, path.as_str())
                        .next()
                        .is_some()
            },
        )
    };
    drift.enforce(request.strict)?;
    files.truncate(MAX_SCAN_FILES as usize);
    response.truncated = capped;
    if capped {
        note(&mut response.partial_reasons, "lookup cap", None);
    }
    if revision_changed {
        note(&mut response.partial_reasons, "revision changed", None);
    }
    let sources = route_links::route_files(request, deadline, generation.id, &files, capped);
    let mut routes = sources.as_ref().map(|sources| {
        RouteScan::read(
            &workspace.root,
            sources.files.as_deref().unwrap_or(&files),
            sources.cut,
            deadline,
        )
    });
    let mut incomplete_scan = scan::scan(
        request,
        deadline,
        &workspace.root,
        &files,
        routes.as_mut(),
        &mut response,
    ) || capped;
    if request.include_handler_locations
        && let Some(reason) =
            handlers::resolve(&request.repo, generation.id, &mut response.facts, deadline)
    {
        note(&mut response.partial_reasons, reason, None);
        incomplete_scan = true;
    }
    response.freshness = if revision_changed || response.stale_files > 0 {
        if request.strict {
            if revision_changed {
                return Err(SearchError::AppRevisionChanged);
            }
            return Err(SearchError::Stale(response.stale_files));
        }
        Freshness::Stale
    } else if incomplete_scan || response.incomplete_files > 0 || response.hidden_prefixes {
        Freshness::Partial
    } else {
        Freshness::Fresh
    };
    response.freshness = drift.freshness(response.freshness);
    response.worktree_notice = drift.notice();
    if response.worktree_notice.is_some() {
        response
            .partial_reasons
            .retain(|reason| reason.reason != "stale");
    }
    Ok(response)
}

fn validate(request: &ApplicationRequest) -> Result<(), SearchError> {
    if !(1..=MAX_LIMIT).contains(&request.limit) {
        return Err(SearchError::LimitOutOfRange);
    }
    if request
        .query
        .as_ref()
        .is_some_and(|query| query.len() > MAX_PATTERN_BYTES)
    {
        return Err(SearchError::PatternTooLong);
    }
    if request.adapter.as_ref().is_some_and(|id| {
        !registry::adapters()
            .iter()
            .any(|adapter| adapter.descriptor().id == id)
    }) {
        return Err(SearchError::UnknownAppAdapter);
    }
    if request.category.as_ref().is_some_and(|name| {
        !AppCategory::ALL
            .iter()
            .any(|category| category.as_str() == name)
    }) {
        return Err(SearchError::UnknownAppCategory);
    }
    Ok(())
}
