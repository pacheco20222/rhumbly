//! `rhumbly expand`: the bytes behind an expansion handle, re-verified against the index.

use crate::{ContextError, ExpandReport, MAX_BUDGET_BYTES, handle::Handle};
use rhumbly_core::{ByteRange, Freshness};
use rhumbly_index::{PublishedGeneration, PublishedState, read_published};
use rhumbly_search::{DEFAULT_TIMEOUT, WorktreeCheck, prefix_within, read_verified};
use std::{path::Path, time::Instant};

/// An expansion of one handle.
pub struct ExpandRequest {
    /// Handle text from `rhumbly context`.
    pub handle: String,
    /// Hard byte bound for the escaped text.
    pub budget_bytes: usize,
}

/// Reads the range a handle names.
///
/// The handle must name the currently published generation, the stored digest of its file, and
/// bytes on disk that still hash to it. The path is a validated relative path opened without
/// following symlinks. A range larger than the budget is cut to a prefix on a character
/// boundary and reported as truncated.
pub fn expand(start: &Path, request: &ExpandRequest) -> Result<ExpandReport, ContextError> {
    if !(1..=MAX_BUDGET_BYTES).contains(&request.budget_bytes) {
        return Err(ContextError::BudgetOutOfRange);
    }
    let handle = Handle::decode(&request.handle)?;
    let (generation, bytes, worktree) = verified_file(start, &handle)?;
    let from = usize::try_from(handle.range.start()).ok();
    let to = usize::try_from(handle.range.end()).ok();
    let slice = from
        .zip(to)
        .and_then(|(from, to)| bytes.get(from..to))
        .ok_or(ContextError::MalformedHandle(
            "handle range is outside the file",
        ))?;
    let text = std::str::from_utf8(slice).map_err(|_| {
        ContextError::MalformedHandle("handle range is not on character boundaries")
    })?;
    let (shown, used) = prefix_within(text, request.budget_bytes);
    let preceding = bytes[..from.unwrap_or(0)]
        .iter()
        .filter(|&&byte| byte == b'\n');
    let shown_end = u64::try_from(shown.len())
        .ok()
        .and_then(|length| handle.range.start().checked_add(length))
        .ok_or(ContextError::MalformedHandle("handle range is invalid"))?;
    let byte_range = ByteRange::new(handle.range.start(), shown_end)
        .map_err(|_| ContextError::MalformedHandle("handle range is invalid"))?;
    Ok(ExpandReport {
        generation: generation.id,
        revision: generation.revision,
        freshness: worktree.freshness(Freshness::Fresh),
        worktree_notice: worktree.notice(),
        path: handle.path,
        handle_range: handle.range,
        byte_range,
        line: u64::try_from(preceding.count()).unwrap_or(0) + 1,
        truncated: shown.len() < text.len(),
        text: shown.to_owned(),
        file_hash: handle.file_hash,
        budget_used: used,
    })
}

/// The pinned generation, its revision and the verified bytes of the handle's file, after
/// checking that the handle still describes the published index.
fn verified_file(
    start: &Path,
    handle: &Handle,
) -> Result<(PublishedGeneration, Vec<u8>, WorktreeCheck), ContextError> {
    let started = Instant::now();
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
    if generation.id != handle.generation {
        return Err(ContextError::HandleInvalidated("generation changed"));
    }
    let record = files
        .binary_search_by(|file| file.path.cmp(&handle.path))
        .ok()
        .map(|index| &files[index])
        .filter(|record| record.content_hash == Some(handle.file_hash))
        .ok_or(ContextError::HandleInvalidated(
            "file is not in the generation",
        ))?;
    let mut bytes = Vec::new();
    if !read_verified(&workspace.root, record, &handle.file_hash, &mut bytes) {
        return Err(ContextError::HandleInvalidated(
            "file changed since indexing",
        ));
    }
    let worktree = WorktreeCheck::compare(
        &workspace,
        &generation,
        &files,
        DEFAULT_TIMEOUT.saturating_sub(started.elapsed()),
        |_| true,
    );
    Ok((generation, bytes, worktree))
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn prefix_stops_on_a_character_boundary_within_budget() {
        assert_eq!(prefix_within("abcdef", 4), ("abcd", 4));
        assert_eq!(prefix_within("aéb", 2), ("a", 1));
        assert_eq!(prefix_within("a\"b", 2), ("a", 1));
        assert_eq!(prefix_within("short", 100), ("short", 5));
    }
}
