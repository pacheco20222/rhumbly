use crate::{Channel, ChannelStats, ContextError, ContextRequest};
use rhumbly_core::{RelativePath, Revision, language_for_path};
use rhumbly_index::{FileRecord, GenerationId, PublishedState, read_published};
use rhumbly_search::{Skipped, VerifiedFiles, WorktreeCheck};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Stale paths listed in a report.
const STALE_EXAMPLE_LIMIT: usize = 20;

/// Facts that make the snapshot partial or the output incomplete.
#[derive(Default)]
pub(crate) struct Notes {
    pub(crate) generation_changed: bool,
    pub(crate) timed_out: bool,
    pub(crate) missing_extractions: usize,
    pub(crate) partial_extractions: usize,
    pub(crate) examined_files: usize,
    pub(crate) unexamined_files: usize,
}

/// State shared by every stage of one compilation, pinned to one published generation.
pub(crate) struct Run<'a> {
    pub(crate) start: &'a Path,
    pub(crate) request: &'a ContextRequest,
    pub(crate) generation: GenerationId,
    pub(crate) revision: Option<Revision>,
    pub(crate) index_dir: PathBuf,
    pub(crate) reader: VerifiedFiles<PathBuf, Vec<FileRecord>>,
    pub(crate) notes: Notes,
    pub(crate) worktree: WorktreeCheck,
    pub(crate) stats: BTreeMap<Channel, ChannelStats>,
    deadline: Option<Instant>,
    stale_paths: BTreeSet<RelativePath>,
    skipped: Skipped,
}

impl<'a> Run<'a> {
    /// Pins the published generation and starts the deadline.
    pub(crate) fn open(start: &'a Path, request: &'a ContextRequest) -> Result<Self, ContextError> {
        let deadline = Instant::now().checked_add(request.timeout);
        let (workspace, (generation, files)) = match read_published(start)? {
            PublishedState::Available {
                workspace,
                snapshot,
            } => (workspace, snapshot),
            PublishedState::Unavailable(_) => return Err(ContextError::NoPublishedIndex),
            PublishedState::RootMismatch { index_dir, .. } => {
                return Err(ContextError::RootMismatch(index_dir));
            }
        };
        let remaining = deadline.map_or(Duration::MAX, |end| {
            end.saturating_duration_since(Instant::now())
        });
        let worktree = WorktreeCheck::compare(&workspace, &generation, &files, remaining, |path| {
            request
                .language
                .is_none_or(|lang| language_for_path(path) == Some(lang))
        });
        worktree
            .enforce(request.strict)
            .map_err(|error| match error {
                rhumbly_search::SearchError::Stale(count) => ContextError::Stale(count),
                error => error.into(),
            })?;
        Ok(Self {
            start,
            request,
            generation: generation.id,
            revision: generation.revision,
            index_dir: workspace.index_dir(),
            reader: VerifiedFiles::new(workspace.root, files),
            notes: Notes::default(),
            worktree,
            stats: BTreeMap::new(),
            deadline,
            stale_paths: BTreeSet::new(),
            skipped: Skipped::default(),
        })
    }

    /// Time left for the next library call, or `None` once the deadline has passed.
    pub(crate) fn remaining(&mut self) -> Option<Duration> {
        let left = match self.deadline {
            Some(limit) => limit.saturating_duration_since(Instant::now()),
            None => Duration::MAX,
        };
        if left.is_zero() {
            self.notes.timed_out = true;
            return None;
        }
        Some(left)
    }

    /// Whether results read at `generation` belong to the pinned snapshot. A different
    /// generation is flagged, its results are dropped, and strict mode fails.
    pub(crate) fn accept(&mut self, generation: GenerationId) -> Result<bool, ContextError> {
        if generation == self.generation {
            return Ok(true);
        }
        self.notes.generation_changed = true;
        if self.request.strict {
            return Err(ContextError::GenerationChanged);
        }
        Ok(false)
    }

    /// Records one channel's candidate count; `capped` sticks once set.
    pub(crate) fn record(&mut self, channel: Channel, candidates: usize, capped: bool) {
        let stats = self.stats.entry(channel).or_default();
        stats.candidates += candidates;
        stats.capped |= capped;
    }

    /// Records call links a channel skipped as too generic to count as evidence.
    pub(crate) fn record_generic_skips(&mut self, channel: Channel, skipped: usize) {
        self.stats.entry(channel).or_default().skipped_generic += skipped;
    }

    /// Merges what a library call skipped. Searches rescan the same files, so counts take the
    /// maximum rather than a sum, and stale paths are a union.
    pub(crate) fn absorb(&mut self, other: &Skipped) {
        let own = &mut self.skipped;
        own.stale_files = own.stale_files.max(other.stale_files);
        own.invalid_index_entries = own.invalid_index_entries.max(other.invalid_index_entries);
        own.oversized = own.oversized.max(other.oversized);
        own.unstable = own.unstable.max(other.unstable);
        own.binary_files = own.binary_files.max(other.binary_files);
        own.non_utf8_matches = own.non_utf8_matches.max(other.non_utf8_matches);
        self.stale_paths.extend(other.stale_paths.iter().cloned());
    }

    /// Everything skipped so far, including files the reader found stale.
    pub(crate) fn skipped(&self) -> Skipped {
        let mut skipped = self.skipped.clone();
        let mut paths = self.stale_paths.clone();
        paths.extend(self.reader.skipped.stale_paths.iter().cloned());
        skipped.stale_files = skipped
            .stale_files
            .max(self.reader.skipped.stale_files)
            .max(paths.len());
        skipped.invalid_index_entries += self.reader.skipped.invalid_index_entries;
        skipped.non_utf8_matches += self.reader.skipped.non_utf8_matches;
        skipped.stale_paths = paths.into_iter().take(STALE_EXAMPLE_LIMIT).collect();
        skipped
    }
}
