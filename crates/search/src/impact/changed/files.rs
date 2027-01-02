use super::{Comparison, Current};
use crate::impact::{
    Change, Evidence, FileChange, Hunk, ImpactError,
    dependents::{Root, collect_roots},
    symbols::{self, Declarations, Source},
};
use rhumbly_core::{ByteRange, ContentHash, RelativePath, language_for_path};
use rhumbly_workspace::git::{BlobId, line_hunks};

mod script_tests;

const MAX_HUNKS: usize = 4096;
const MAX_DIFF_LINES: usize = 50_000;

impl Comparison<'_, '_> {
    pub(super) fn changed(
        &mut self,
        path: &RelativePath,
        old: Option<BlobId>,
        now: Option<Current>,
        roots: &mut Vec<Root>,
    ) -> Result<bool, ImpactError> {
        if self.report.changed_files.len() == self.request.limit {
            self.report.truncate("changed_files_limit");
            return Ok(false);
        }
        let old_bytes = match old {
            Some(id) => match self.base.blob(id, self.limits.max_file_bytes)? {
                Some(bytes) if self.charge_read(bytes.len()) => Some(bytes),
                Some(_) => return Ok(false),
                None => {
                    self.incomplete("file_size");
                    return Ok(true);
                }
            },
            None => None,
        };
        let before = old_bytes.as_deref().map(|bytes| Source {
            path,
            revision: self.base.revision.as_str(),
            bytes,
            hash: ContentHash::new(*blake3::hash(bytes).as_bytes()),
            crlf_checkout: false,
        });
        let after = now.as_ref().map(|now| Source {
            path,
            revision: "worktree",
            bytes: &now.bytes,
            hash: now.hash,
            crlf_checkout: now.crlf_checkout,
        });
        self.record_change(
            path,
            before.as_ref(),
            after.as_ref(),
            now.as_ref().is_some_and(|now| now.fresh),
            roots,
        )
    }

    pub(super) fn skipped_file(
        &mut self,
        path: &RelativePath,
        kind: Change,
    ) -> Result<bool, ImpactError> {
        let reason = if kind == Change::Unsupported {
            "unsupported_worktree_file"
        } else {
            "unreadable_worktree_file"
        };
        self.incomplete(reason);
        self.record_file(FileChange {
            path: path.clone(),
            kind,
            before: None,
            after: None,
            binary: false,
            hunks: Vec::new(),
            untracked: false,
        })
    }

    pub(super) fn record_file(&mut self, mut file: FileChange) -> Result<bool, ImpactError> {
        if self.report.changed_files.len() == self.request.limit {
            self.report.truncate("changed_files_limit");
            return Ok(false);
        }
        file.untracked = self.comparing_untracked;
        self.report.file(file)
    }

    fn record_change(
        &mut self,
        path: &RelativePath,
        before: Option<&Source<'_>>,
        after: Option<&Source<'_>>,
        fresh: bool,
        roots: &mut Vec<Root>,
    ) -> Result<bool, ImpactError> {
        let binary = before
            .iter()
            .chain(after.iter())
            .any(|source| is_binary(source.bytes));
        let hunks = self.hunks(before, after, binary);
        let file = FileChange {
            path: path.clone(),
            kind: match (before, after) {
                (Some(_), Some(_)) => Change::Modified,
                (None, _) => Change::Added,
                (_, None) => Change::Deleted,
            },
            before: before.and_then(file_evidence),
            after: after.and_then(file_evidence),
            binary,
            hunks,
            untracked: false,
        };
        let changes = if binary {
            None
        } else {
            self.declarations(&file, before, after, fresh)?
        };
        if matches!(file.kind, Change::Added | Change::Deleted) {
            self.report
                .test_recommendation
                .require_full_suite("untracked_or_deleted_files");
        }
        if binary {
            self.report.note("binary_changed_files");
        }
        if !self.record_file(file)? {
            return Ok(false);
        }
        if let Some((old, new)) = changes {
            self.symbols(roots, &old, &new, before, after)?;
            if let Some(after) = after {
                self.script_tests(&old, &new, before, after);
            }
        }
        Ok(true)
    }

    fn symbols(
        &mut self,
        roots: &mut Vec<Root>,
        old: &Declarations,
        new: &Declarations,
        before: Option<&Source<'_>>,
        after: Option<&Source<'_>>,
    ) -> Result<(), ImpactError> {
        let Some(file) = self.report.changed_files.last() else {
            return Ok(());
        };
        let hunks = &file.hunks;
        let changes = symbols::classify(
            old,
            new,
            hunks,
            before.map_or(&[], |source| source.bytes),
            after.map_or(&[], |source| source.bytes),
        )
        .take(
            self.request
                .limit
                .saturating_sub(self.report.changed_symbols.len())
                + 1,
        )
        .collect::<Vec<_>>();
        for change in changes {
            if self.deadline.expired() {
                break;
            }
            if self.report.changed_symbols.len() >= self.request.limit {
                self.report.truncate("changed_symbols_limit");
                break;
            }
            let fact = change.fact();
            if !self.report.symbol(fact.clone())? {
                break;
            }
            if change.kind == Change::Deleted {
                self.report
                    .note("deleted_symbols_have_no_current_callers_check");
            }
            if change.kind != Change::Deleted && change.declaration.marked_test {
                self.report.changed_test(&fact);
            }
            collect_roots(&change, fact, roots, self.report);
        }
        Ok(())
    }

    fn declarations(
        &mut self,
        file: &FileChange,
        before: Option<&Source<'_>>,
        after: Option<&Source<'_>>,
        fresh: bool,
    ) -> Result<Option<(Declarations, Declarations)>, ImpactError> {
        let Some(language) = language_for_path(&file.path) else {
            self.report.note("unsupported_language_files");
            return Ok(None);
        };
        let before = match before {
            Some(source) => symbols::read(source, language, None, self.deadline, self.report)?,
            None => Declarations::empty(),
        };
        let after = match after {
            Some(source) => symbols::read(
                source,
                language,
                self.snapshot.filter(|_| fresh),
                self.deadline,
                self.report,
            )?,
            None => Declarations::empty(),
        };
        Ok(Some((before, after)))
    }

    fn hunks(
        &mut self,
        before: Option<&Source<'_>>,
        after: Option<&Source<'_>>,
        binary: bool,
    ) -> Vec<Hunk> {
        if let (Some(before), Some(after)) = (before, after)
            && !binary
            && !self.deadline.expired()
        {
            let lines = before
                .bytes
                .iter()
                .chain(after.bytes)
                .filter(|&&byte| byte == b'\n')
                .take(MAX_DIFF_LINES + 1)
                .count();
            if lines > MAX_DIFF_LINES {
                self.report.truncate("diff_line_cap");
                return Vec::new();
            }
            let mut hunks: Vec<_> = line_hunks(before.bytes, after.bytes, after.crlf_checkout)
                .take(MAX_HUNKS + 1)
                .map(|hunk| {
                    hunk.map(|(before, after)| Hunk {
                        before: before.into(),
                        after: after.into(),
                    })
                })
                .collect::<Option<Vec<_>>>()
                .unwrap_or_else(|| {
                    self.report.truncate("invalid_hunk_range");
                    Vec::new()
                });
            if hunks.len() > MAX_HUNKS {
                self.report.truncate("hunk_cap");
                hunks.truncate(MAX_HUNKS);
            }
            return hunks;
        }
        Vec::new()
    }
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0) || std::str::from_utf8(bytes).is_err()
}

fn file_evidence(source: &Source<'_>) -> Option<Evidence> {
    let range = ByteRange::new(0, source.bytes.len() as u64).ok()?;
    Some(Evidence::new(
        source.revision,
        source.hash,
        range,
        "rhumbly.git-blob/1",
    ))
}
