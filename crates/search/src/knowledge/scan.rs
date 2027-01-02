use super::{KnowledgeRequest, KnowledgeResponse, KnowledgeResult};
use crate::{VerifiedFiles, coverage_reason::note, deadline::Deadline, read_verified};
use rhumbly_adapters::knowledge::{KnowledgeKind, KnowledgeLimits, extract, supports_path};
use rhumbly_core::Freshness;
use rhumbly_store::{FileRecord, FileState, PublishedGeneration};
use rhumbly_workspace::Workspace;
use std::path::Path;

const MAX_SCAN_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SCAN_FILES: usize = 10_000;

pub(super) struct Scan<'a> {
    pub(super) request: &'a KnowledgeRequest,
    pub(super) deadline: Deadline,
    pub(super) response: KnowledgeResponse,
    pub(super) verified: VerifiedFiles<&'a Path, &'a [FileRecord]>,
    pub(super) partial: bool,
    workspace: &'a Workspace,
    files: &'a [FileRecord],
    query: Option<String>,
    limits: KnowledgeLimits,
    buffer: Vec<u8>,
    worktree: Option<crate::WorktreeCheck>,
}

impl<'a> Scan<'a> {
    pub(super) fn new(
        workspace: &'a Workspace,
        generation: &PublishedGeneration,
        files: &'a [FileRecord],
        request: &'a KnowledgeRequest,
        deadline: Deadline,
    ) -> Self {
        let unavailable = request
            .revision
            .as_ref()
            .is_some_and(|requested| generation.revision.as_ref() != Some(requested));
        Self {
            request,
            deadline,
            workspace,
            files,
            response: if unavailable {
                KnowledgeResponse::unavailable()
            } else {
                KnowledgeResponse {
                    generation: Some(generation.id),
                    revision: generation.revision.clone(),
                    freshness: Freshness::Fresh,
                    worktree_notice: None,
                    unmatched_path: request
                        .path_prefix
                        .as_ref()
                        .filter(|filter| !files.iter().any(|file| filter.matches(&file.path)))
                        .map(|filter| filter.original().to_owned()),
                    partial_reasons: Vec::new(),
                    results: Vec::new(),
                    stale_files: 0,
                    revision_changed: workspace.revision != generation.revision,
                    truncated: false,
                }
            },
            verified: VerifiedFiles::new(&workspace.root, files),
            partial: false,
            query: request.query.as_ref().map(|query| query.to_lowercase()),
            limits: KnowledgeLimits::default(),
            buffer: Vec::new(),
            worktree: None,
        }
    }

    pub(super) fn check_worktree(
        &mut self,
        generation: &PublishedGeneration,
    ) -> Result<(), crate::SearchError> {
        if self.response.freshness != Freshness::Unavailable {
            let drift = crate::WorktreeCheck::compare(
                self.workspace,
                generation,
                self.files,
                self.deadline.remaining(),
                |path| {
                    (supports_path(path.as_str())
                        && self
                            .request
                            .path_prefix
                            .as_ref()
                            .is_none_or(|filter| filter.matches(path)))
                        || (self.request.include_citations
                            && crate::freshness::structural(path, None))
                },
            );
            drift.enforce(self.request.strict)?;
            self.worktree = Some(drift);
        }
        Ok(())
    }

    pub(super) fn collect(&mut self) {
        if self.response.freshness == Freshness::Unavailable || self.response.revision_changed {
            return;
        }
        let mut scanned = 0;
        let mut bytes = 0u64;
        for record in self.files {
            if self.deadline.expired() {
                note(&mut self.response.partial_reasons, "deadline", None);
                self.partial = true;
                break;
            }
            if !supports_path(record.path.as_str())
                || self
                    .request
                    .path_prefix
                    .as_ref()
                    .is_some_and(|filter| !filter.matches(&record.path))
            {
                continue;
            }
            let hashed = record.file_state == FileState::Hashed;
            let cost = if hashed { record.size } else { 0 };
            if scanned >= MAX_SCAN_FILES || bytes.saturating_add(cost) > MAX_SCAN_BYTES {
                let reason = if scanned >= MAX_SCAN_FILES {
                    "lookup cap"
                } else {
                    "extraction limit"
                };
                note(
                    &mut self.response.partial_reasons,
                    reason,
                    Some(&record.path),
                );
                self.partial = true;
                break;
            }
            scanned += 1;
            bytes += cost;
            self.read(record);
        }
    }

    fn read(&mut self, record: &FileRecord) {
        let Some(hash) = record
            .content_hash
            .filter(|_| record.file_state == FileState::Hashed)
        else {
            note(
                &mut self.response.partial_reasons,
                "unreadable or oversized file",
                Some(&record.path),
            );
            self.partial = true;
            return;
        };
        if !read_verified(&self.workspace.root, record, &hash, &mut self.buffer) {
            note(
                &mut self.response.partial_reasons,
                "stale",
                Some(&record.path),
            );
            self.response.stale_files += 1;
            return;
        }
        if self.response.truncated {
            return;
        }
        let mut limits = self.limits.clone();
        limits.timeout = limits.timeout.min(self.deadline.remaining());
        let mut extracted = extract(record.path.as_str(), &self.buffer, &limits);
        if extracted.partial {
            let reason = if self.deadline.expired() {
                "deadline"
            } else {
                "extraction limit"
            };
            note(
                &mut self.response.partial_reasons,
                reason,
                Some(&record.path),
            );
            self.partial = true;
        }
        extracted.items.retain(|item| {
            (self.request.include_citations || item.kind != KnowledgeKind::Citation)
                && self.request.kind.is_none_or(|kind| kind == item.kind)
                && self
                    .query
                    .as_ref()
                    .is_none_or(|query| item.qualified_name.to_lowercase().contains(query))
        });
        extracted.items.sort_by(|left, right| {
            (
                left.byte_range.start(),
                left.byte_range.end(),
                &left.qualified_name,
            )
                .cmp(&(
                    right.byte_range.start(),
                    right.byte_range.end(),
                    &right.qualified_name,
                ))
        });
        let remaining = self.request.limit - self.response.results.len();
        self.response.truncated |= extracted.items.len() > remaining;
        self.response
            .results
            .extend(
                extracted
                    .items
                    .into_iter()
                    .take(remaining)
                    .map(|item| KnowledgeResult {
                        item,
                        path: record.path.clone(),
                        file_hash: hash,
                        revision: self.response.revision.clone(),
                        targets: Vec::new(),
                    }),
            );
    }

    pub(super) fn finish(mut self) -> KnowledgeResponse {
        self.response.stale_files += self.verified.skipped.stale_files;
        for path in &self.verified.skipped.stale_paths {
            note(&mut self.response.partial_reasons, "stale", Some(path));
        }
        if self.response.revision_changed {
            note(&mut self.response.partial_reasons, "revision changed", None);
        } else if self.deadline.expired() {
            note(&mut self.response.partial_reasons, "deadline", None);
        }
        if self.response.freshness != Freshness::Unavailable {
            self.response.freshness =
                if self.response.revision_changed || self.response.stale_files > 0 {
                    Freshness::Stale
                } else if self.partial || self.deadline.expired() {
                    Freshness::Partial
                } else {
                    Freshness::Fresh
                };
        }
        if let Some(drift) = self.worktree {
            self.response.freshness = drift.freshness(self.response.freshness);
            self.response.worktree_notice = drift.notice();
            if self.response.worktree_notice.is_some() {
                self.response
                    .partial_reasons
                    .retain(|reason| reason.reason != "stale");
            }
        }
        self.response
    }
}
