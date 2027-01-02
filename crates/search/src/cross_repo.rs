//! Snapshot-grounded dependency and contract retrieval (FR-06, FR-11).
mod lock_resolution;
mod resolve;
mod scan;

pub use rhumbly_adapters::cross_repo::{Ecosystem, Fact, FactKind};
use rhumbly_core::{Certainty, ContentHash, Freshness, RelativePath, Revision};
use rhumbly_index::{GenerationId, PublishedState, read_published_matching_files};
use rhumbly_workspace::PathFilter;
use serde::{Serialize, Serializer};
use std::{path::PathBuf, time::Duration};

use crate::{
    DEFAULT_LIMIT, DEFAULT_TIMEOUT, MAX_LIMIT, MAX_PATTERN_BYTES, MAX_TIMEOUT_SECS, SearchError,
    coverage_reason::note, deadline::Deadline,
};

#[derive(Debug)]
pub struct CrossRepoRequest {
    pub repo: PathBuf,
    pub revision: Option<Revision>,
    pub query: Option<String>,
    pub ecosystem: Option<Ecosystem>,
    pub path_prefix: Option<PathFilter>,
    pub only_unresolved: bool,
    pub limit: usize,
    pub strict: bool,
    pub timeout: Duration,
}

impl Default for CrossRepoRequest {
    fn default() -> Self {
        Self {
            repo: PathBuf::from("."),
            revision: None,
            query: None,
            ecosystem: None,
            path_prefix: None,
            only_unresolved: false,
            limit: DEFAULT_LIMIT,
            strict: false,
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct GroundedFact {
    pub path: RelativePath,
    pub revision: Option<Revision>,
    #[serde(serialize_with = "serialize_hash")]
    pub file_hash: ContentHash,
    pub line: usize,
    /// A verified local identity in the same generation.
    pub target: Option<RelativePath>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_from: Option<RelativePath>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution_certainty: Option<Certainty>,
    #[serde(flatten)]
    pub fact: Fact,
}

fn serialize_hash<S: Serializer>(hash: &ContentHash, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(hash)
}

#[derive(Debug, Serialize)]
pub struct CrossRepoResponse {
    pub generation: Option<GenerationId>,
    pub revision: Option<Revision>,
    pub freshness: Freshness,
    #[serde(skip)]
    pub worktree_notice: Option<String>,
    #[serde(skip)]
    pub unmatched_path: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub partial_reasons: Vec<crate::CoverageReason>,
    pub facts: Vec<GroundedFact>,
    pub stale_files: usize,
    pub skipped_files: usize,
    pub truncated: bool,
}

/// Queries dependency evidence from the pinned published generation.
pub fn cross_repo(request: &CrossRepoRequest) -> Result<CrossRepoResponse, SearchError> {
    validate(request)?;
    let deadline = Deadline::after(request.timeout);
    let path_matches = |path: &str| {
        request
            .path_prefix
            .as_ref()
            .is_none_or(|filter| filter.matches_str(path))
    };
    let manifest_matches = |path: &str| {
        rhumbly_adapters::cross_repo::ecosystem(path)
            .is_some_and(|ecosystem| request.ecosystem.is_none_or(|filter| filter == ecosystem))
    };
    let manifest_snapshot = read_published_matching_files(
        &request.repo,
        deadline.remaining(),
        scan::MAX_MANIFESTS + 1,
        manifest_matches,
        request
            .path_prefix
            .as_ref()
            .map(|_| &path_matches as &dyn Fn(&str) -> bool),
    );
    let (workspace, ((generation, mut files), path_matched)) = match manifest_snapshot {
        Ok(PublishedState::Available {
            workspace,
            snapshot,
        }) => (workspace, snapshot),
        Ok(PublishedState::Unavailable(_)) if request.strict => {
            return Err(SearchError::NoPublishedIndex);
        }
        Ok(PublishedState::Unavailable(_)) => {
            return Ok(CrossRepoResponse {
                worktree_notice: Some(crate::NO_INDEX_NOTICE.to_owned()),
                ..empty(Freshness::Unavailable)
            });
        }
        Ok(PublishedState::RootMismatch { index_dir, .. }) => {
            return Err(SearchError::RootMismatch(index_dir));
        }
        Err(rhumbly_index::IndexError::Store(rhumbly_store::StoreError::Interrupted))
            if !request.strict =>
        {
            return Ok(CrossRepoResponse {
                truncated: true,
                worktree_notice: crate::WorktreeCheck::incomplete().notice(),
                partial_reasons: vec![crate::CoverageReason {
                    reason: "deadline",
                    paths: Vec::new(),
                }],
                ..empty(Freshness::Unavailable)
            });
        }
        Err(rhumbly_index::IndexError::Store(rhumbly_store::StoreError::Interrupted)) => {
            return Err(SearchError::DependencyScanIncomplete);
        }
        Err(error) => return Err(error.into()),
    };
    if request.revision.is_some() && request.revision != generation.revision {
        return Err(SearchError::RevisionUnavailable);
    }
    let revision_changed = workspace.revision != generation.revision;
    if request.strict && revision_changed {
        return Err(SearchError::StaleRevision);
    }
    let drift = if files.len() > scan::MAX_MANIFESTS {
        crate::WorktreeCheck::incomplete()
    } else {
        crate::WorktreeCheck::compare(
            &workspace,
            &generation,
            &files,
            deadline.remaining(),
            |path| path_matches(path.as_str()) && manifest_matches(path.as_str()),
        )
    };
    drift.enforce(request.strict)?;
    if request.path_prefix.is_none() {
        files.sort_by_key(|file| is_lockfile(&file.path));
    }
    let scan = scan::collect(
        &workspace.root,
        &files,
        generation.revision.as_ref(),
        deadline,
    );
    let mut report = finish(request, generation, revision_changed, scan, deadline)?;
    report.freshness = drift.freshness(report.freshness);
    report.worktree_notice = drift.notice();
    if report.worktree_notice.is_some() {
        report
            .partial_reasons
            .retain(|reason| reason.reason != "stale");
    }
    if !path_matched {
        report.unmatched_path = request
            .path_prefix
            .as_ref()
            .map(|filter| filter.original().to_owned());
    }
    Ok(report)
}

fn empty(freshness: Freshness) -> CrossRepoResponse {
    CrossRepoResponse {
        generation: None,
        revision: None,
        freshness,
        worktree_notice: None,
        unmatched_path: None,
        partial_reasons: Vec::new(),
        facts: Vec::new(),
        stale_files: 0,
        skipped_files: 0,
        truncated: false,
    }
}

fn finish(
    request: &CrossRepoRequest,
    generation: rhumbly_index::PublishedGeneration,
    revision_changed: bool,
    mut scan: scan::Scan,
    deadline: Deadline,
) -> Result<CrossRepoResponse, SearchError> {
    if request.strict && scan.stale_files != 0 {
        return Err(SearchError::Stale(scan.stale_files));
    }
    let resolved = resolve::resolve(&mut scan.facts, deadline);
    let locked = lock_resolution::resolve(&mut scan.facts, deadline);
    if !resolved || !locked {
        note(&mut scan.reasons, "deadline", None);
        scan.incomplete = true;
    }
    if revision_changed {
        note(&mut scan.reasons, "revision changed", None);
    }
    if request.strict && (scan.incomplete || scan.unverified) {
        return Err(SearchError::DependencyScanIncomplete);
    }
    let freshness = if revision_changed || scan.stale_files != 0 {
        Freshness::Stale
    } else if scan.incomplete || scan.skipped_files > 0 || scan.truncated {
        Freshness::Partial
    } else {
        Freshness::Fresh
    };
    scan.facts.retain(|fact| matches(fact, request));
    scan.facts.sort_by(|left, right| {
        sort_key(left, request.path_prefix.is_none())
            .cmp(&sort_key(right, request.path_prefix.is_none()))
    });
    let truncated = scan.incomplete || scan.truncated || scan.facts.len() > request.limit;
    scan.facts.truncate(request.limit);
    Ok(CrossRepoResponse {
        generation: Some(generation.id),
        revision: generation.revision,
        freshness,
        worktree_notice: None,
        unmatched_path: None,
        partial_reasons: scan.reasons,
        facts: scan.facts,
        stale_files: scan.stale_files,
        skipped_files: scan.skipped_files,
        truncated,
    })
}

fn sort_key(
    fact: &GroundedFact,
    prefer_manifests: bool,
) -> (bool, &RelativePath, u64, Ecosystem, &str) {
    (
        prefer_manifests && is_lockfile(&fact.path),
        &fact.path,
        fact.fact.byte_range.start(),
        fact.fact.ecosystem,
        &fact.fact.name,
    )
}

fn is_lockfile(path: &RelativePath) -> bool {
    matches!(
        path.as_str().rsplit('/').next(),
        Some(
            "Cargo.lock"
                | "composer.lock"
                | "package-lock.json"
                | "packages.lock.json"
                | "project.assets.json"
                | "poetry.lock"
                | "uv.lock"
                | "pnpm-lock.yaml"
                | "yarn.lock"
                | "go.sum"
        )
    )
}

fn matches(fact: &GroundedFact, request: &CrossRepoRequest) -> bool {
    if request.only_unresolved && fact.fact.certainty != Certainty::Unresolved {
        return false;
    }
    if request
        .path_prefix
        .as_ref()
        .is_some_and(|filter| !filter.matches(&fact.path))
    {
        return false;
    }
    request.query.as_ref().is_none_or(|query| {
        fact.fact.name.contains(query)
            || fact
                .fact
                .package
                .as_ref()
                .is_some_and(|name| name.contains(query))
    })
}

fn validate(request: &CrossRepoRequest) -> Result<(), SearchError> {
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
    if request.timeout.is_zero() || request.timeout > Duration::from_secs(MAX_TIMEOUT_SECS) {
        return Err(SearchError::TimeoutOutOfRange);
    }
    Ok(())
}
