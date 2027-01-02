//! Git's CRLF conversion, applied in memory. No filter driver or other command runs.

use super::{BlobId, GitReadError, read_worktree_index};
use crate::WalkLimits;
use gix::{
    AttributeStack, Repository,
    attrs::{StateRef, search::Outcome},
    bstr::ByteSlice,
    filter::plumbing::eol,
    object::Kind,
    worktree::stack::state::attributes::Source,
};
use rhumbly_core::RelativePath;
use std::borrow::Cow;

/// How worktree bytes differ from a stored blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeContent {
    /// Git would store the same content.
    Unchanged,
    /// The content differs byte for byte.
    Modified,
    /// The content differs after the CRLF to LF conversion that Git applies to this path,
    /// so line endings are not part of the difference. Compare [`lf_line_endings`] bytes.
    ModifiedCrlfCheckout,
}

/// Replaces every CRLF with LF.
pub fn lf_line_endings(bytes: &[u8]) -> Cow<'_, [u8]> {
    if !bytes.contains_str("\r\n") {
        return Cow::Borrowed(bytes);
    }
    let mut converted = Vec::with_capacity(bytes.len());
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        match line.strip_suffix(b"\r\n") {
            Some(text) => {
                converted.extend_from_slice(text);
                converted.push(b'\n');
            }
            None => converted.extend_from_slice(line),
        }
    }
    Cow::Owned(converted)
}

/// Compares worktree files with blobs the way Git does for line endings, following
/// `core.autocrlf` and the `text`, `crlf` and `eol` attributes.
pub struct WorktreeComparer<'repo> {
    repository: &'repo Repository,
    /// Read only when a file with CRLF differs from its blob.
    rules: Option<Rules<'repo>>,
}

struct Rules<'repo> {
    index: gix::index::State,
    attributes: AttributeStack<'repo>,
    selected: Outcome,
    auto_crlf: bool,
}

/// What `git add` does with CRLF at one path.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Conversion {
    Never,
    Always,
    /// Only for text whose indexed content has no CRLF.
    Auto,
}

impl<'repo> WorktreeComparer<'repo> {
    pub(super) fn new(repository: &'repo Repository) -> Self {
        Self {
            repository,
            rules: None,
        }
    }

    /// Whether Git would store `bytes` as the blob `stored`, without any conversion.
    pub fn stores_as(&self, stored: BlobId, bytes: &[u8]) -> Result<bool, GitReadError> {
        Ok(self.hash(bytes)? == stored)
    }

    /// `core.symlinks=false`: Git checks a symlink out as a file that holds its target.
    pub fn links_are_plain_files(&self) -> bool {
        self.repository.config_snapshot().boolean("core.symlinks") == Some(false)
    }

    pub fn compare(
        &mut self,
        path: &RelativePath,
        stored: BlobId,
        bytes: &[u8],
    ) -> Result<WorktreeContent, GitReadError> {
        if self.hash(bytes)? == stored {
            return Ok(WorktreeContent::Unchanged);
        }
        if !bytes.contains_str("\r\n") {
            return Ok(WorktreeContent::Modified);
        }
        let conversion = self.rules()?.conversion(path)?;
        if conversion == Conversion::Never {
            return Ok(WorktreeContent::Modified);
        }
        let Some(converted) = convert(bytes, conversion, None)? else {
            return Ok(WorktreeContent::Modified);
        };
        // Git keeps CRLF at an `auto` path whose indexed content already has it.
        if conversion == Conversion::Auto && self.index_keeps_crlf(path, stored, bytes)? {
            return Ok(WorktreeContent::Modified);
        }
        if self.hash(&converted)? == stored {
            return Ok(WorktreeContent::Unchanged);
        }
        // Content committed with CRLF keeps its line endings in the comparison.
        if self
            .blob(stored)?
            .is_none_or(|blob| blob.contains_str("\r\n"))
        {
            return Ok(WorktreeContent::Modified);
        }
        Ok(WorktreeContent::ModifiedCrlfCheckout)
    }

    fn hash(&self, bytes: &[u8]) -> Result<BlobId, GitReadError> {
        gix::objs::compute_hash(self.repository.object_hash(), Kind::Blob, bytes)
            .map_err(GitReadError::Object)
    }

    /// The blob's bytes, unless it is not a blob or is above the per-file limit.
    fn blob(&self, id: BlobId) -> Result<Option<Vec<u8>>, GitReadError> {
        read_blob(self.repository, id, WalkLimits::default().max_file_bytes)
    }

    /// Whether the indexed blob has CRLF, when it is not the blob being compared.
    /// A converted file that matches `stored` itself proves that `stored` has none.
    fn index_keeps_crlf(
        &mut self,
        path: &RelativePath,
        stored: BlobId,
        bytes: &[u8],
    ) -> Result<bool, GitReadError> {
        let indexed = self
            .rules()?
            .index
            .entry_by_path(path.as_str().into())
            .map(|entry| entry.id)
            .filter(|&id| id != stored);
        let Some(indexed) = indexed.map(|id| self.blob(id)).transpose()?.flatten() else {
            return Ok(false);
        };
        Ok(convert(bytes, Conversion::Auto, Some(&indexed))?.is_none())
    }

    fn rules(&mut self) -> Result<&mut Rules<'repo>, GitReadError> {
        match self.rules {
            Some(ref mut rules) => Ok(rules),
            None => {
                let rules = Rules::read(self.repository)?;
                Ok(self.rules.insert(rules))
            }
        }
    }
}

pub(super) fn read_blob(
    repository: &Repository,
    id: BlobId,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, GitReadError> {
    let header = repository.find_header(id).map_err(GitReadError::Object)?;
    if header.kind() != Kind::Blob || header.size() > max_bytes {
        return Ok(None);
    }
    let mut blob = repository.find_blob(id).map_err(GitReadError::Object)?;
    Ok(Some(std::mem::take(&mut blob.data)))
}

/// The stored form of `bytes`, or `None` when Git would keep them as they are.
fn convert(
    bytes: &[u8],
    conversion: Conversion,
    indexed: Option<&[u8]>,
) -> Result<Option<Vec<u8>>, GitReadError> {
    let digest = match conversion {
        Conversion::Never => return Ok(None),
        Conversion::Always => eol::AttributesDigest::Text,
        Conversion::Auto => eol::AttributesDigest::TextAuto,
    };
    let mut converted = Vec::new();
    let changed = eol::convert_to_git(
        bytes,
        digest,
        &mut converted,
        &mut |buffer| {
            Ok(indexed.map(|indexed| {
                buffer.clear();
                buffer.extend_from_slice(indexed);
            }))
        },
        Default::default(),
    )
    .map_err(GitReadError::LineEndings)?;
    Ok(changed.then_some(converted))
}

impl<'repo> Rules<'repo> {
    fn read(repository: &'repo Repository) -> Result<Self, GitReadError> {
        // An unreadable or split index only loses attribute files that are not checked out.
        let index = match read_worktree_index(repository) {
            Ok(Some(index)) => index,
            Ok(None) | Err(GitReadError::WorktreeIndex) => {
                gix::index::State::new(repository.object_hash())
            }
            Err(error) => return Err(error),
        };
        let attributes = repository
            .attributes_only(&index, Source::WorktreeThenIdMapping)
            .map_err(GitReadError::LineEndings)?;
        let selected = attributes.selected_attribute_matches(["text", "crlf", "eol"]);
        let config = repository.config_snapshot();
        let auto_crlf = config
            .string("core.autocrlf")
            .is_some_and(|value| value.eq_ignore_ascii_case(b"input"))
            || config.boolean("core.autocrlf") == Some(true);
        Ok(Self {
            index,
            attributes,
            selected,
            auto_crlf,
        })
    }

    /// Follows `git_path_check_crlf` and `convert_attrs` in Git.
    fn conversion(&mut self, path: &RelativePath) -> Result<Conversion, GitReadError> {
        self.selected.reset();
        self.attributes
            .at_entry(path.as_str(), None)
            .map_err(GitReadError::LineEndings)?
            .matching_attributes(&mut self.selected);
        let mut states = self
            .selected
            .iter_selected()
            .map(|found| found.assignment.state);
        let text = states.next().and_then(text_conversion);
        let crlf = states.next().and_then(text_conversion);
        let has_eol = matches!(
            states.next(),
            Some(StateRef::Value(value)) if matches!(value.as_bstr().as_bytes(), b"lf" | b"crlf")
        );
        Ok(match text.or(crlf) {
            Some(conversion) => conversion,
            None if has_eol => Conversion::Always,
            None if self.auto_crlf => Conversion::Auto,
            None => Conversion::Never,
        })
    }
}

fn text_conversion(state: StateRef<'_>) -> Option<Conversion> {
    match state {
        StateRef::Set => Some(Conversion::Always),
        StateRef::Unset => Some(Conversion::Never),
        StateRef::Value(value) if value.as_bstr() == "input" => Some(Conversion::Always),
        StateRef::Value(value) if value.as_bstr() == "auto" => Some(Conversion::Auto),
        StateRef::Value(_) | StateRef::Unspecified => None,
    }
}
