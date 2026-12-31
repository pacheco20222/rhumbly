use crate::{
    FileRecord, GenerationId, PublishedSnapshot, Store, StoreError,
    deadline::Watchdog,
    extraction::bound_json_array,
    lookup::{Expansion, expand},
    read::{published, read_files},
};
use rhumbly_core::{ByteRange, ContentHash, Language, RelativePath, SymbolKind, language_for_path};
use rusqlite::{Connection, Row, params};

mod qualified;
mod rows;

pub use qualified::{PhpDefinition, PhpDefinitionQuery};

pub(crate) use rows::{
    SymbolRow, decode_arity, decode_range, decode_status, decode_type_arity, decode_value_type,
    symbol_rows,
};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

/// Name and kind predicates for the pinned lookup.
pub struct SymbolQuery<'a> {
    /// Unqualified name.
    pub name: &'a str,
    /// Use SQLite ASCII case folding for the name.
    pub ignore_case: bool,
    /// Allowed kinds, or an empty slice for every kind.
    pub kinds: &'a [SymbolKind],
}

/// A stored definition associated with a path in the published generation.
#[derive(Clone, Debug)]
pub struct SymbolCandidate {
    /// Repository-relative file.
    pub path: RelativePath,
    /// Digest that grounds the ranges.
    pub file_hash: ContentHash,
    /// Syntactic definition kind.
    pub kind: SymbolKind,
    /// Unqualified source name.
    pub name: String,
    /// Enclosing declarations.
    pub container: Option<String>,
    /// Definition byte range, absent if the stored range is invalid.
    pub range: Option<ByteRange>,
    /// Name byte range, absent if the stored range is invalid.
    pub name_range: Option<ByteRange>,
    /// Versioned extractor label.
    pub extractor: String,
    /// Language recorded by the extractor.
    pub language: String,
}

/// Most example paths kept for each kind of incomplete coverage.
const COVERAGE_EXAMPLES: usize = 5;

/// Extraction coverage of published paths in one supported language.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LanguageCoverage {
    /// Published paths of this language, including paths without a digest.
    pub files: usize,
    /// Successful or partial extractions.
    pub extracted: usize,
    /// Incomplete extractions, included in extracted.
    pub partial: usize,
    /// Failed extractions.
    pub failed: usize,
    /// Up to five paths with partial extraction, in path order.
    pub partial_paths: Vec<RelativePath>,
    /// Up to five paths with failed extraction, in path order.
    pub failed_paths: Vec<RelativePath>,
    /// Up to five paths without extraction coverage, in path order.
    pub missing_paths: Vec<RelativePath>,
}

impl LanguageCoverage {
    /// Published paths without a successful or deterministically failed extraction.
    pub fn missing(&self) -> usize {
        self.files.saturating_sub(self.extracted + self.failed)
    }
}

/// Pinned index metadata, lookup candidates and structural coverage.
#[derive(Debug)]
pub struct SymbolSnapshot {
    /// Generation metadata and its file records.
    pub snapshot: PublishedSnapshot,
    /// Definition candidates before search-side filters.
    pub candidates: Vec<SymbolCandidate>,
    /// Per-language file counts.
    pub coverage: BTreeMap<Language, LanguageCoverage>,
    /// Extractions whose content had more published paths than one lookup expands.
    pub omitted_paths: usize,
    /// The deadline interrupted the candidate query, so `candidates` is empty and incomplete.
    pub timed_out: bool,
}

impl Store {
    /// Finds candidates from the supplied extractor IDs in the pinned published generation.
    ///
    /// Rows are ranked (exact spelling, then extraction and ordinal) and capped at `limit`
    /// before they expand to published paths. A statement still running at `timeout`
    /// is interrupted and reported through [`SymbolSnapshot::timed_out`].
    pub fn find_symbols(
        &mut self,
        query: &SymbolQuery<'_>,
        limit: usize,
        current_extractor_ids: &[&str],
        timeout: Duration,
    ) -> Result<Option<SymbolSnapshot>, StoreError> {
        let started = Instant::now();
        let tx = self.connection.transaction()?;
        let Some(generation) = published(&tx)? else {
            return Ok(None);
        };
        let files = read_files(&tx, generation.id, generation.file_count)?;
        let extractors = bound_json_array(&tx, current_extractor_ids)?;
        let coverage = coverage(&tx, generation.id, &files, &extractors)?;
        let watchdog = Watchdog::start(&tx, timeout.saturating_sub(started.elapsed()))?;
        let found = candidates(&tx, generation.id, query, &extractors, limit);
        drop(watchdog);
        let (candidates, omitted_paths, timed_out) = match found {
            Ok(found) => (found.items, found.omitted_paths, false),
            Err(StoreError::Interrupted) => (Vec::new(), 0, true),
            Err(error) => return Err(error),
        };
        tx.commit()?;
        Ok(Some(SymbolSnapshot {
            snapshot: (generation, files),
            candidates,
            coverage,
            omitted_paths,
            timed_out,
        }))
    }
}

fn candidates(
    connection: &Connection,
    generation: GenerationId,
    query: &SymbolQuery<'_>,
    extractors: &str,
    limit: usize,
) -> Result<Expansion<SymbolCandidate>, StoreError> {
    let rows = symbol_rows(connection, generation, query, extractors, None, limit)?
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let mut expansion = expand(
        connection,
        generation,
        &rows,
        limit,
        |row| row.extraction_id,
        SymbolRow::at,
    )?;
    expansion.items.sort_by(|a, b| {
        (a.name != query.name, &a.path, a.range.map(ByteRange::start)).cmp(&(
            b.name != query.name,
            &b.path,
            b.range.map(ByteRange::start),
        ))
    });
    Ok(expansion)
}

pub(super) fn bound_kinds(
    connection: &Connection,
    query: &SymbolQuery<'_>,
) -> Result<String, StoreError> {
    let mut kinds = Vec::new();
    for name in query.kinds.iter().map(|kind| kind.as_str()) {
        if !kinds.contains(&name) {
            kinds.push(name);
        }
    }
    bound_json_array(connection, &kinds)
}

pub(super) fn coverage(
    connection: &Connection,
    generation: GenerationId,
    files: &[FileRecord],
    extractors: &str,
) -> Result<BTreeMap<Language, LanguageCoverage>, StoreError> {
    let mut coverage =
        BTreeMap::from(Language::ALL.map(|lang| (lang, LanguageCoverage::default())));
    for file in files {
        if let Some(language) = language_for_path(&file.path) {
            coverage.entry(language).or_default().files += 1;
        }
    }
    let mut statement = connection.prepare(
        "SELECT f.path, e.language, MAX(e.status = 'ok'), MAX(e.status = 'partial')
         FROM file f JOIN content c ON c.hash = f.content_hash
         JOIN extraction e ON e.content_id = c.id
         WHERE f.generation_id = ?1 AND e.status IN ('ok', 'partial', 'failed')
           AND e.extractor IN (SELECT value FROM json_each(?2))
         GROUP BY f.path, e.language ORDER BY f.path COLLATE BINARY",
    )?;
    let mut rows = statement.query(params![generation, extractors])?;
    // The pinned file reads use the same binary path order as the extraction rows.
    let mut files = files.iter().peekable();
    while let Some(row) = rows.next()? {
        let path = RelativePath::new(row.get::<_, String>(0)?)?;
        while let Some(file) = files.next_if(|file| file.path < path) {
            note_missing(&file.path, &mut coverage);
        }
        if tally_extraction(row, &path, &mut coverage)? {
            files.next_if(|file| file.path == path);
        }
    }
    for file in files {
        note_missing(&file.path, &mut coverage);
    }
    Ok(coverage)
}

fn tally_extraction(
    row: &Row<'_>,
    path: &RelativePath,
    coverage: &mut BTreeMap<Language, LanguageCoverage>,
) -> Result<bool, StoreError> {
    let Some(language) = language_for_path(path) else {
        return Ok(false);
    };
    if row.get::<_, String>(1)? != language.as_str() {
        return Ok(false);
    }
    let complete = row.get::<_, bool>(2)?;
    let partial = row.get::<_, bool>(3)?;
    let counts = coverage.entry(language).or_default();
    counts.extracted += usize::from(complete || partial);
    counts.partial += usize::from(!complete && partial);
    counts.failed += usize::from(!complete && !partial);
    if !complete {
        let paths = if partial {
            &mut counts.partial_paths
        } else {
            &mut counts.failed_paths
        };
        note_path(paths, path);
    }
    Ok(true)
}

fn note_missing(path: &RelativePath, coverage: &mut BTreeMap<Language, LanguageCoverage>) {
    if let Some(language) = language_for_path(path) {
        note_path(
            &mut coverage.entry(language).or_default().missing_paths,
            path,
        );
    }
}

fn note_path(paths: &mut Vec<RelativePath>, path: &RelativePath) {
    if paths.len() < COVERAGE_EXAMPLES {
        paths.push(path.clone());
    }
}
