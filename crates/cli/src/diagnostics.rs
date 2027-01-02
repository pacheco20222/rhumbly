use crate::output::escaped_path;
use rhumbly_core::Language;
use rhumbly_search::{Skipped, symbols::LanguageCoverage};
use std::{cell::RefCell, collections::BTreeMap, path::Path};

thread_local! {
    /// Warnings of the running command, when a transport collects them instead of stderr.
    static CAPTURED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

/// Reports something that changes how the answer must be read. The CLI prints it to stderr.
pub(super) fn say(line: String) {
    CAPTURED.with_borrow_mut(|captured| match captured {
        Some(lines) => lines.push(line),
        None => eprintln!("{line}"),
    });
}

/// Runs `command` and returns the warnings it reported.
pub(super) fn capture<T>(command: impl FnOnce() -> T) -> (T, Vec<String>) {
    CAPTURED.set(Some(Vec::new()));
    let outcome = command();
    (outcome, CAPTURED.take().unwrap_or_default())
}

/// What a structural lookup learned about its snapshot, reported on stderr.
pub(super) struct SnapshotNotes<'a> {
    pub(super) skipped: &'a Skipped,
    pub(super) has_worktree_notice: bool,
    pub(super) coverage: &'a BTreeMap<Language, LanguageCoverage>,
    pub(super) language: Option<Language>,
    pub(super) index_dir: &'a Path,
    pub(super) timed_out: bool,
}

impl SnapshotNotes<'_> {
    /// Prints warnings for stale files, invalid entries, missing extractions and a deadline.
    pub(super) fn warn(&self) {
        if !self.has_worktree_notice && self.skipped.stale_files > 0 {
            say(format!(
                "warning: {} indexed files changed since indexing and were excluded from results; run `rhumbly index`",
                self.skipped.stale_files
            ));
        }
        if self.skipped.invalid_index_entries > 0 {
            say(format!(
                "warning: skipped {} invalid index entries; delete {} and run `rhumbly index`",
                self.skipped.invalid_index_entries,
                escaped_path(self.index_dir)
            ));
        }
        for (language, coverage) in self.coverage {
            let missing = coverage.missing();
            if missing > 0 && self.language.is_none_or(|scope| scope == *language) {
                say(format!(
                    "warning: missing extractions for {missing} of {} {} files; `rhumbly index` helps unless they are over 1 MiB, unreadable or too slow to parse",
                    coverage.files,
                    language.as_str()
                ));
            }
        }
        if self.timed_out {
            warn_timeout();
        }
    }
}

/// Tells the user the query stopped at its wall-clock limit.
pub(super) fn warn_timeout() {
    say(
        "warning: query stopped at its deadline; results are incomplete. Raise --timeout"
            .to_owned(),
    );
}
