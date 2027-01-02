//! `--path <folder>`: the sweep restricted to the supported files below a workspace folder.

use crate::output::escaped;
use rhumbly_core::{Language, RelativePath};
use rhumbly_workspace::{WalkLimits, WalkedFile, Workspace, walk_pruned};
use serde::Serialize;

/// Files below the folder that no language server checks.
#[derive(Default, Serialize)]
pub(super) struct LeftOut {
    pub(super) unsupported_language: usize,
    /// Supported files of a language that `--language` did not select.
    pub(super) other_language: usize,
}

impl LeftOut {
    pub(super) fn write_compact(&self, text: &mut String) -> std::fmt::Result {
        use std::fmt::Write as _;
        let parts: Vec<_> = [
            (self.unsupported_language, "of an unsupported language"),
            (self.other_language, "of another language"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect();
        if !parts.is_empty() {
            write!(text, "\nleft out: {}", parts.join(", "))?;
        }
        Ok(())
    }
}

pub(super) struct FolderScope {
    folder: RelativePath,
    files: usize,
}

impl FolderScope {
    pub(super) fn header(&self, truncated: bool) -> String {
        let path = escaped(self.folder.as_str());
        if self.files == 0 && !truncated {
            return format!(
                "no supported files to check in {path} (ignored, secret and symlinked files are never checked)"
            );
        }
        let cut = if truncated { " (truncated)" } else { "" };
        format!("path diagnostics: {path}{cut}")
    }
}

pub(super) struct FolderSelection {
    pub(super) files: Vec<WalkedFile>,
    pub(super) scope: FolderScope,
    pub(super) left_out: LeftOut,
    pub(super) truncated: bool,
}

pub(super) fn collect(
    workspace: &Workspace,
    folder: RelativePath,
    selected: Option<Language>,
) -> anyhow::Result<FolderSelection> {
    // Only the folder and the folders leading to it are walked.
    let target = format!("{}/", folder.as_str());
    let walked = walk_pruned(workspace, &WalkLimits::default(), move |directory| {
        let directory = format!("{}/", directory.as_str());
        !directory.starts_with(&target) && !target.starts_with(&directory)
    })?;
    let prefix = format!("{}/", folder.as_str());
    let mut left_out = LeftOut::default();
    let mut files = Vec::new();
    for file in walked.files {
        if !file.path.as_str().starts_with(&prefix) {
            continue;
        }
        match Language::for_path(&file.path) {
            None => left_out.unsupported_language += 1,
            Some(kind) if selected.is_some_and(|selected| selected != kind) => {
                left_out.other_language += 1;
            }
            Some(_) => files.push(file),
        }
    }
    Ok(FolderSelection {
        scope: FolderScope {
            folder,
            files: files.len(),
        },
        files,
        left_out,
        truncated: walked.skipped.unreadable > 0 || walked.skipped.too_deep > 0,
    })
}
