//! SQLite storage for atomically published file index generations.
#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::expect_used))]

mod calls;
pub use calls::StoredImport;
mod deadline;
mod doctor;
mod error;
mod extraction;
mod gc;
mod generation;
mod import_names;
mod import_resolve;
mod invalidation;
mod lookup;
mod maintenance;
mod observations;
mod open;
mod read;
mod reference_write;
mod semantic;
mod status_coverage;
mod status_paths;
mod symbol_bases;
mod symbols;

pub use calls::export::{ExportDetail, ExportFact};
pub use calls::{
    CallDefinition, CallReference, CallSnapshot, DefinitionScan, PartialTypeQuery, ReferenceScan,
    StoredReference,
};
pub use doctor::{
    Check, CheckStatus, DoctorReport, FileSizes, GenerationSummary, HealthStatus, PageStats,
};
pub use error::StoreError;
pub use extraction::{CacheKey, CachedExtraction, ExtractionOutcome, ExtractionState};
pub use gc::{GcOptions, GcReport};
pub use generation::{GenerationEdge, GenerationFacts, GenerationSymbol};
pub use import_names::{ImportAliasRow, ImportNames, StoredImportName};
pub use import_resolve::{
    GoModule, GoModules, ImportLookup, ImportMemo, MAX_CONFIG_BYTES, MAX_CONFIG_READS,
    MAX_IMPORT_FILES, MAX_IMPORT_HOPS, PackageManifest, ResolvedGoImport, ResolvedImport, TsConfig,
    is_go_package_file, parse_go_mod, parse_package_json, parse_tsconfig, resolve_go_import_call,
    resolve_import_call_once, select_imported_definition,
};
pub use invalidation::{
    FileExtractionState, FileReferenceFact, FileSymbolFact, InvalidationSnapshot,
    InvalidationSnapshotState,
};
pub use maintenance::MaintenanceReport;
pub use observations::{ObservationIngest, ObservationInput, ObservationList, ObservationRecord};
pub use read::PublishedSnapshot;
pub use semantic::{
    SemanticEdgeInput, SemanticEdgeKind, SemanticImportSummary, SemanticIndexInput,
    SemanticSymbolInput, StoredSemanticEdge, StoredSemanticIndex,
};
pub use status_coverage::{CoverageSnapshot, ExtractionCoverage};
pub use status_paths::{
    PublishedPathSnapshot, StoredExtractionStatus, StoredPathExtraction, StoredPathRecord,
};
pub use symbols::{
    LanguageCoverage, PhpDefinition, PhpDefinitionQuery, SymbolCandidate, SymbolQuery,
    SymbolSnapshot,
};
#[cfg(test)]
mod tests;

use rhumbly_core::{ContentHash, RelativePath, Revision};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::HashSet,
    time::{SystemTime, UNIX_EPOCH},
};

/// Page cache for a publish, as SQLite's negative KiB `cache_size` (256 MiB).
const PUBLISH_CACHE_KIB: i64 = -262_144;
pub const RETAINED_GENERATIONS: std::num::NonZeroU32 = std::num::NonZeroU32::MIN.saturating_add(1);

/// SQLite identifier for an index generation.
pub type GenerationId = i64;

/// The observed contents and metadata of one workspace file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRecord {
    /// Canonical path from the workspace root.
    pub path: RelativePath,
    /// Size in bytes.
    pub size: u64,
    /// Modification time in Unix nanoseconds.
    pub mtime_ns: i64,
    /// BLAKE3 digest for a successfully hashed file.
    pub content_hash: Option<ContentHash>,
    /// Whether the file was hashed, oversized, or unstable.
    pub file_state: FileState,
}

/// The outcome of observing an indexed file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileState {
    /// A stable observation produced a digest.
    Hashed,
    /// The file exceeded the hashing limit.
    Oversized,
    /// The file changed or stopped being a regular file during indexing.
    Unstable,
}

impl FileState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Hashed => "hashed",
            Self::Oversized => "oversized",
            Self::Unstable => "unstable",
        }
    }
}

/// A generation that completed publication.
#[derive(Debug)]
pub struct PublishedGeneration {
    /// SQLite generation identifier.
    pub id: GenerationId,
    /// Git revision at indexing time.
    pub revision: Option<Revision>,
    /// Creation time in Unix milliseconds.
    pub created_at_ms: i64,
    /// Number of recorded files.
    pub file_count: u64,
}

/// A connection to an Rhumbly SQLite index.
pub struct Store {
    connection: Connection,
}

impl Store {
    /// Atomically publishes file records, preserving cached extractions for retained content.
    pub fn publish_generation(
        &mut self,
        revision: Option<&Revision>,
        files: impl IntoIterator<Item = FileRecord>,
    ) -> Result<GenerationId, StoreError> {
        self.publish(revision, files, &[], &HashSet::new(), None)
    }

    /// Atomically publishes files and their validated extractions, checking cache
    /// keys reused by the caller and retiring IDs outside its current extractor list.
    /// Returns the generation ID and warnings from post-publication maintenance.
    pub fn publish_with_extractions(
        &mut self,
        revision: Option<&Revision>,
        files: impl IntoIterator<Item = FileRecord>,
        extractions: &[CachedExtraction],
        reused: &HashSet<CacheKey>,
        current_extractor_ids: &[&str],
    ) -> Result<(GenerationId, MaintenanceReport), StoreError> {
        let id = self.publish(
            revision,
            files,
            extractions,
            reused,
            Some(current_extractor_ids),
        )?;
        Ok((id, maintenance::maintain(&self.connection)))
    }

    fn publish(
        &mut self,
        revision: Option<&Revision>,
        files: impl IntoIterator<Item = FileRecord>,
        extractions: &[CachedExtraction],
        reused: &HashSet<CacheKey>,
        current_extractor_ids: Option<&[&str]>,
    ) -> Result<GenerationId, StoreError> {
        let created = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
        if current_extractor_ids.is_none() {
            return self.publish_transaction(revision, files, extractions, reused, None, created);
        }
        // Large publishes benefit from a bigger page cache; restore the connection's setting after.
        let previous: i64 = self
            .connection
            .pragma_query_value(None, "cache_size", |row| row.get(0))?;
        self.connection
            .pragma_update(None, "cache_size", PUBLISH_CACHE_KIB)?;
        let result = self.publish_transaction(
            revision,
            files,
            extractions,
            reused,
            current_extractor_ids,
            created,
        );
        let restored = self.connection.pragma_update(None, "cache_size", previous);
        let id = result?;
        restored?;
        Ok(id)
    }

    fn publish_transaction(
        &mut self,
        revision: Option<&Revision>,
        files: impl IntoIterator<Item = FileRecord>,
        extractions: &[CachedExtraction],
        reused: &HashSet<CacheKey>,
        current_extractor_ids: Option<&[&str]>,
        created: i64,
    ) -> Result<GenerationId, StoreError> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous: Option<GenerationId> = tx
            .query_row(
                "SELECT generation_id FROM published WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        extraction::verify_reused(&tx, reused)?;
        tx.execute(
            "INSERT INTO generation (revision, created_at_ms) VALUES (?1, ?2)",
            params![revision.map(Revision::as_str), created],
        )?;
        let id = tx.last_insert_rowid();
        if let Some(extractor_ids) = current_extractor_ids {
            let mut statement = tx.prepare_cached(
                "INSERT INTO generation_extractor (generation_id, extractor) VALUES (?1, ?2)",
            )?;
            for extractor in extractor_ids {
                statement.execute(params![id, extractor])?;
            }
        }
        let count = insert_files(&tx, id, files)?;
        reference_write::publish(&tx, extractions)?;
        semantic::retain::retain_unchanged(&tx, id)?;
        tx.execute(
            "UPDATE generation SET file_count = ?1 WHERE id = ?2",
            params![count, id],
        )?;
        tx.execute(
            "INSERT INTO published (singleton, generation_id) VALUES (1, ?1)
             ON CONFLICT(singleton) DO UPDATE SET generation_id = excluded.generation_id",
            [id],
        )?;
        if let Some(previous) = previous {
            tx.execute(
                "UPDATE observation SET snapshot_id = ?1
                 WHERE snapshot_id = ?2 AND file_path IS NOT NULL AND file_hash IS NOT NULL
                   AND EXISTS (
                       SELECT 1 FROM file f
                       WHERE f.generation_id = ?1
                         AND f.path = observation.file_path
                         AND f.content_hash = observation.file_hash
                   )",
                params![id, previous],
            )?;
        }
        tx.execute(
            "DELETE FROM generation
             WHERE id NOT IN (SELECT id FROM generation ORDER BY id DESC LIMIT ?1)",
            [i64::from(RETAINED_GENERATIONS.get())],
        )?;
        extraction::collect_garbage(&tx, current_extractor_ids)?;
        tx.commit()?;
        Ok(id)
    }
}

fn insert_files(
    connection: &Connection,
    generation: GenerationId,
    files: impl IntoIterator<Item = FileRecord>,
) -> Result<i64, StoreError> {
    let mut insert = connection.prepare_cached(
        "INSERT INTO file (generation_id, path, size, mtime_ns, content_hash, file_state)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    let mut intern = connection.prepare_cached(
        "INSERT INTO content (hash, size) VALUES (?1, ?2) ON CONFLICT(hash) DO NOTHING",
    )?;
    let mut count = 0;
    for record in files {
        let size = i64::try_from(record.size)?;
        if let Some(hash) = record.content_hash {
            intern.execute(params![hash.as_bytes().as_slice(), size])?;
        }
        insert.execute(params![
            generation,
            record.path.as_str(),
            size,
            record.mtime_ns,
            record
                .content_hash
                .as_ref()
                .map(|hash| hash.as_bytes().as_slice()),
            record.file_state.as_str()
        ])?;
        count += 1;
    }
    Ok(count)
}
