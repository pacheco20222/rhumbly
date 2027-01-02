//! Prose and agent instructions repeat the words of a task without being the code it is about.

use crate::{Channel, Evidence};
use std::path::Path;

/// Folders that hold instructions for coding agents.
const AGENT_FOLDERS: &[&str] = &[".agents", ".claude", ".codex", ".cursor", ".gemini"];
const AGENT_FILES: &[&str] = &["agents.md", "claude.md", "gemini.md"];
const PROSE_EXTENSIONS: &[&str] = &["adoc", "markdown", "md", "mdc", "mdx", "rst", "txt"];
/// Task words that ask for documentation.
const DOCUMENT_WORDS: &[&str] = &[
    "changelog",
    "doc",
    "docs",
    "documentation",
    "guide",
    "readme",
];

pub(super) fn task_mentions_documents(task: &str) -> bool {
    task.split(|c: char| !c.is_alphanumeric()).any(|word| {
        DOCUMENT_WORDS
            .iter()
            .any(|document| word.eq_ignore_ascii_case(document))
    })
}

fn is_document_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let mut folders: Vec<&str> = lower.split('/').collect();
    let file = folders.pop().unwrap_or_default();
    let prose = Path::new(file)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| PROSE_EXTENSIONS.contains(&extension));
    prose
        || AGENT_FILES.contains(&file)
        || folders.iter().any(|folder| AGENT_FOLDERS.contains(folder))
}

/// A document that only word matches selected. A document the task names by path is not one.
pub(super) fn is_word_matched_document(path: &str, evidence: &[Evidence]) -> bool {
    let named = evidence.iter().any(|entry| {
        entry.channel == Channel::Path
            && entry
                .term
                .as_deref()
                .is_some_and(|term| term.contains(['.', '/']))
    });
    !named && !evidence.iter().any(|entry| entry.identity) && is_document_path(path)
}
