use crate::{
    FileRecord, GenerationId, PublishedSnapshot, Store, StoreError,
    extraction::bound_json_array,
    read::{published, read_files},
};
use rhumbly_core::{Language, RelativePath, language_for_path};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;

/// Most paths listed for each kind of incomplete extraction in one language.
const LISTED_PATHS: usize = 100;

/// Published file and fact counts for a supported language.
#[derive(Debug, Default)]
pub struct ExtractionCoverage {
    /// Published paths for this language.
    pub indexed_files: usize,
    /// Paths with successful or partial extractions.
    pub extracted_files: usize,
    /// Paths with partial extractions, included in extracted_files.
    pub partial_files: usize,
    /// Published definitions, counted per path.
    pub symbols: u64,
    /// Published call sites, counted per path.
    pub references: u64,
    /// Paths with a persisted failed or timed-out extraction.
    pub error_files: usize,
    /// The first partly parsed paths in path order, at most 100.
    pub partial_paths: Vec<RelativePath>,
    /// The first failed or timed-out paths in path order, at most 100.
    pub failed_paths: Vec<RelativePath>,
}

/// Pinned file and extraction counts.
#[derive(Debug)]
pub struct CoverageSnapshot {
    /// Generation metadata and its file records.
    pub snapshot: PublishedSnapshot,
    /// Counts for each supported language.
    pub languages: BTreeMap<Language, ExtractionCoverage>,
    /// Published paths with no supported structural language.
    pub unsupported_files: usize,
}

impl Store {
    /// Reads files and structural coverage in one published read transaction.
    pub fn published_coverage(
        &mut self,
        extractor_ids: &BTreeMap<Language, &str>,
    ) -> Result<Option<CoverageSnapshot>, StoreError> {
        let tx = self.connection.transaction()?;
        let Some(generation) = published(&tx)? else {
            return Ok(None);
        };
        let files = read_files(&tx, generation.id, generation.file_count)?;
        let extractors =
            bound_json_array(&tx, &extractor_ids.values().copied().collect::<Vec<_>>())?;
        let mut languages =
            BTreeMap::from(Language::ALL.map(|language| (language, ExtractionCoverage::default())));
        let unsupported_files = count_files(&files, &mut languages);
        count_extractions(
            &tx,
            generation.id,
            &extractors,
            extractor_ids,
            &mut languages,
        )?;
        tx.commit()?;
        Ok(Some(CoverageSnapshot {
            snapshot: (generation, files),
            languages,
            unsupported_files,
        }))
    }
}

fn count_files(
    files: &[FileRecord],
    languages: &mut BTreeMap<Language, ExtractionCoverage>,
) -> usize {
    let mut unsupported = 0;
    for file in files {
        if let Some(language) = language_for_path(&file.path) {
            languages.entry(language).or_default().indexed_files += 1;
        } else {
            unsupported += 1;
        }
    }
    unsupported
}

fn count_extractions(
    connection: &Connection,
    generation: GenerationId,
    extractors: &str,
    extractor_ids: &BTreeMap<Language, &str>,
    languages: &mut BTreeMap<Language, ExtractionCoverage>,
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(
        "SELECT f.path, e.language, e.extractor, e.status, e.symbol_count, e.reference_count
         FROM file f JOIN content c ON c.hash = f.content_hash
         JOIN extraction e ON e.content_id = c.id
         WHERE f.generation_id = ?1
           AND e.extractor IN (SELECT value FROM json_each(?2))",
    )?;
    let mut rows = statement.query(params![generation, extractors])?;
    while let Some(row) = rows.next()? {
        let path = RelativePath::new(row.get::<_, String>(0)?)?;
        let Some(language) = language_for_path(&path) else {
            continue;
        };
        if row.get::<_, String>(1)? != language.as_str()
            || extractor_ids.get(&language).copied() != Some(row.get::<_, String>(2)?.as_str())
        {
            continue;
        }
        let status: String = row.get(3)?;
        let extracted = matches!(status.as_str(), "ok" | "partial");
        let counts = languages.entry(language).or_default();
        counts.extracted_files += usize::from(extracted);
        counts.partial_files += usize::from(status == "partial");
        counts.error_files += usize::from(!extracted);
        counts.symbols += u64::try_from(row.get::<_, i64>(4)?)?;
        counts.references += u64::try_from(row.get::<_, i64>(5)?)?;
        match status.as_str() {
            "ok" => {}
            "partial" => list(&mut counts.partial_paths, path),
            _ => list(&mut counts.failed_paths, path),
        }
    }
    Ok(())
}

/// Keeps the smallest paths, in order.
fn list(paths: &mut Vec<RelativePath>, path: RelativePath) {
    if let Err(index) = paths.binary_search(&path)
        && index < LISTED_PATHS
    {
        paths.insert(index, path);
        paths.truncate(LISTED_PATHS);
    }
}
