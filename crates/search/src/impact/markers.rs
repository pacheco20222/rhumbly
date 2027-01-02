use super::ImpactReport;
use crate::{deadline::Deadline, read_verified, symbols::SymbolHit};
use rhumbly_adapters::{ExtractLimits, TestMarkers};
use rhumbly_core::{Freshness, Language, RelativePath, language_for_path};
use rhumbly_store::FileRecord;
use rhumbly_workspace::{WalkedFile, open_regular_file};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
};

/// Whether `path` follows a repository test-file naming or directory convention.
pub fn test_path(path: &RelativePath) -> bool {
    let (dirs, file) = path
        .as_str()
        .rsplit_once('/')
        .unwrap_or(("", path.as_str()));
    dirs.split('/')
        .any(|dir| matches!(dir, "test" | "tests") || dir.ends_with("Tests"))
        || file.ends_with("Test.php")
        || file.ends_with("_test.rs")
        || file.ends_with("_test.go")
        || match language_for_path(path) {
            Some(Language::TypeScript | Language::JavaScript) => file
                .rsplit_once('.')
                .is_some_and(|(stem, _)| stem.ends_with(".test") || stem.ends_with(".spec")),
            Some(Language::Python) if file.ends_with(".py") => {
                file.starts_with("test_") || file.ends_with("_test.py")
            }
            _ => false,
        }
}

/// Reads each candidate file once, retaining only marker results after the hash check.
pub(super) struct MarkerCache<'a> {
    root: &'a Path,
    files: &'a [FileRecord],
    deadline: Deadline,
    matches: BTreeMap<RelativePath, BTreeSet<u64>>,
    candidates: BTreeMap<RelativePath, Vec<&'a SymbolHit>>,
}

impl<'a> MarkerCache<'a> {
    pub(super) fn new(root: &'a Path, files: &'a [FileRecord], deadline: Deadline) -> Self {
        Self {
            root,
            files,
            deadline,
            matches: BTreeMap::new(),
            candidates: BTreeMap::new(),
        }
    }

    pub(super) fn register(&mut self, hit: &'a SymbolHit) {
        if !supports_markers(hit.language, &hit.path) {
            return;
        }
        self.candidates
            .entry(hit.path.clone())
            .or_default()
            .push(hit);
    }

    pub(super) fn marked(&mut self, hit: &SymbolHit, report: &mut ImpactReport) -> bool {
        if let Some(candidates) = self.candidates.remove(&hit.path) {
            let marked = self.read(hit, candidates, report);
            self.matches.insert(hit.path.clone(), marked);
        }
        self.matches
            .get(&hit.path)
            .is_some_and(|starts| starts.contains(&hit.byte_range.start()))
    }

    fn read(
        &self,
        hit: &SymbolHit,
        candidates: Vec<&SymbolHit>,
        report: &mut ImpactReport,
    ) -> BTreeSet<u64> {
        let mut bytes = Vec::new();
        let file = self
            .files
            .binary_search_by(|file| file.path.cmp(&hit.path))
            .ok()
            .and_then(|index| self.files.get(index));
        if !file.is_some_and(|file| {
            read_verified(self.root, file, &hit.provenance.file_hash, &mut bytes)
        }) {
            report.note("stale_index");
            report.freshness = Freshness::Stale;
            return BTreeSet::new();
        }
        let Ok(markers) = parse(hit.language, &bytes, self.deadline) else {
            report.truncate("test_markers_unavailable");
            return BTreeSet::new();
        };
        candidates
            .into_iter()
            .take_while(|_| !self.deadline.expired())
            .filter_map(|hit| {
                markers
                    .has(hit.byte_range)
                    .then_some(hit.byte_range.start())
            })
            .collect()
    }
}

pub(super) fn supports_markers(language: Language, path: &RelativePath) -> bool {
    language != Language::Go || path.as_str().ends_with("_test.go")
}

pub(super) fn parse<'a>(
    language: Language,
    source: &'a [u8],
    deadline: Deadline,
) -> Result<TestMarkers<'a>, rhumbly_adapters::AdapterError> {
    let mut limits = ExtractLimits::default();
    limits.timeout = limits.timeout.min(deadline.remaining());
    TestMarkers::parse(language, source, &limits)
}

/// Only needed when no marked test was reached. A negative result requires a complete scan.
pub(super) fn unreached_note(
    root: &Path,
    files: &[WalkedFile],
    deadline: Deadline,
) -> &'static str {
    const MAX_SCAN_BYTES: u64 = 16 * 1024 * 1024;
    const MAX_SCAN_FILES: usize = 512;
    let mut complete = true;
    let mut bytes_left = MAX_SCAN_BYTES;
    let eligible = files.iter().filter_map(|file| {
        let language = language_for_path(&file.path)?;
        supports_markers(language, &file.path).then_some((file, language))
    });
    for (index, (file, language)) in eligible.enumerate() {
        if deadline.expired() || index == MAX_SCAN_FILES || file.size > bytes_left {
            return "test_markers_unconfirmed";
        }
        bytes_left -= file.size;
        match scan_file(root, file, language, deadline) {
            Some(true) => return "test_markers_not_reached",
            Some(false) => {}
            None => complete = false,
        }
    }
    if complete {
        "no_test_markers_found"
    } else {
        "test_markers_unconfirmed"
    }
}

fn scan_file(
    root: &Path,
    file: &WalkedFile,
    language: Language,
    deadline: Deadline,
) -> Option<bool> {
    if file.size > ExtractLimits::default().max_input_bytes as u64 {
        return None;
    }
    let reader = open_regular_file(root, &file.path).ok()??;
    let mut bytes = Vec::new();
    reader.take(file.size + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != file.size {
        return None;
    }
    parse(language, &bytes, deadline)
        .ok()?
        .any(deadline.remaining())
}
