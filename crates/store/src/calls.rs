mod architecture;
pub(crate) mod export;
mod file_scan;
mod imports;
pub use imports::StoredImport;
mod implementations;
mod owners;
mod queries;
mod rows;
mod snapshot;
mod words;

pub use rows::{
    CallDefinition, CallReference, DefinitionScan, ExtractionScan, ReferenceScan, StoredReference,
};

use crate::{
    FileRecord, LanguageCoverage, PublishedGeneration, StoreError, SymbolQuery,
    extraction::bound_json_array,
    lookup::{LANGUAGE_PREDICATE, PublishedPath, expand, symbol_count_query},
    symbols::{SymbolRow, symbol_rows},
};
use rhumbly_core::{ByteRange, ContentHash, Language, RelativePath, SymbolKind};
use rows::{ReferenceRow, decode_reference};
use rusqlite::{Connection, params};
use std::{collections::BTreeMap, time::Instant};

/// Published generation, files and extraction coverage in one read transaction.
pub struct CallSnapshot<'a> {
    /// Generation pinned before looking up any calls or definitions.
    pub generation: PublishedGeneration,
    /// Sorted records for all published files.
    pub files: Vec<FileRecord>,
    /// Per-language file counts.
    pub coverage: BTreeMap<Language, LanguageCoverage>,
    connection: &'a Connection,
    extractors: String,
    deadline: Option<Instant>,
}

impl CallSnapshot<'_> {
    pub(crate) fn connection(&self) -> &Connection {
        self.connection
    }

    /// Fails once the time of the read is over. SQLite watches only its own statements, so work
    /// between them has to ask.
    pub fn check_deadline(&self) -> Result<(), StoreError> {
        match self.deadline {
            Some(deadline) if Instant::now() >= deadline => Err(StoreError::Interrupted),
            _ => Ok(()),
        }
    }

    pub(crate) fn extractors(&self) -> &str {
        &self.extractors
    }
}

/// Partial-type members. Parameters: `?1` generation, `?2` language, `?3` extractor JSON array,
/// `?4` qualified type name, `?5` type kind, `?6` type name, `?7` type container, `?8` excluded
/// paths as a JSON array, `?9` limit.
const PARTIAL_TYPE_MEMBERS: &str = "SELECT s.kind, s.name, s.container, s.start_byte, s.end_byte,
            s.name_start, s.name_end, e.extractor, e.language, e.id, s.ordinal, f.content_hash,
            f.path AS path, e.status, s.extension_receiver, s.value_type, s.param_min, s.param_max,
            s.type_arity,
            (SELECT o.type_arity FROM symbol o
              WHERE o.extraction_id = s.extraction_id AND o.ordinal = s.parent_ordinal)
              AS owner_type_arity
     FROM symbol s
     CROSS JOIN extraction e ON e.id = s.extraction_id
     CROSS JOIN content c ON c.id = e.content_id
     CROSS JOIN file f ON f.content_hash = c.hash
     WHERE f.generation_id = ?1 AND e.language = ?2
       AND e.extractor IN (SELECT value FROM json_each(?3))
       AND e.status IN ('ok', 'partial')
       AND {LANGUAGE_PREDICATE}
       AND s.kind IN ('method', 'constructor')
       AND s.container = ?4
       AND f.path NOT IN (SELECT value FROM json_each(?8))
       AND EXISTS (
            SELECT 1 FROM symbol t
            WHERE t.extraction_id = s.extraction_id
              AND t.kind = ?5 AND t.name = ?6 AND t.container IS ?7)
     ORDER BY f.path, s.start_byte, s.ordinal
     LIMIT ?9";

/// Value-type lookup. Parameters: `?1` generation, `?2` language, `?3` extractor JSON array,
/// `?4` plain name, `?5` PHP global name, `?6` C# arity glob, `?7` limit.
const VALUE_TYPE_DEFINITIONS: &str = "SELECT s.kind, s.name, s.container, s.start_byte, s.end_byte,
            s.name_start, s.name_end, e.extractor, e.language, e.id, s.ordinal, f.content_hash,
            f.path AS path, e.status, s.extension_receiver, s.value_type, s.param_min, s.param_max,
            s.type_arity,
            (SELECT o.type_arity FROM symbol o
              WHERE o.extraction_id = s.extraction_id AND o.ordinal = s.parent_ordinal)
              AS owner_type_arity
     FROM symbol s
     CROSS JOIN extraction e ON e.id = s.extraction_id
     CROSS JOIN content c ON c.id = e.content_id
     CROSS JOIN file f ON f.content_hash = c.hash
     WHERE f.generation_id = ?1 AND e.language = ?2
       AND e.extractor IN (SELECT value FROM json_each(?3))
       AND e.status IN ('ok', 'partial')
       AND {LANGUAGE_PREDICATE}
       AND (s.value_type = ?4 OR s.value_type = ?5
            OR (e.language = 'csharp' AND s.value_type GLOB ?6))
     ORDER BY f.path, s.start_byte, s.ordinal
     LIMIT ?7";

/// Definitions of one published path in source order. Parameters: `?1` generation, `?2` path,
/// `?3` language, `?4` extractor JSON array, `?5` limit.
const FILE_DEFINITIONS: &str = "SELECT s.kind, s.name, s.container, s.start_byte, s.end_byte,
            s.name_start, s.name_end, e.extractor, e.language, e.id, s.ordinal, f.content_hash, e.status, s.extension_receiver, s.value_type, s.param_min, s.param_max, s.type_arity,
            (SELECT o.type_arity FROM symbol o WHERE o.extraction_id = s.extraction_id AND o.ordinal = s.parent_ordinal) AS owner_type_arity
     FROM file f
     CROSS JOIN content c ON c.hash = f.content_hash
     CROSS JOIN extraction e ON e.content_id = c.id
     CROSS JOIN symbol s ON s.extraction_id = e.id
     WHERE f.generation_id = ?1 AND f.path = ?2 AND e.language = ?3
       AND e.extractor IN (SELECT value FROM json_each(?4))
       AND e.status IN ('ok', 'partial')
     ORDER BY s.start_byte, s.end_byte DESC, s.ordinal
     LIMIT ?5";

/// Reference columns and the enclosing definition, selected after ranking and limiting.
const REFERENCE_ROWS: &str = "WITH picked AS (
         SELECT r.extraction_id, r.ordinal, r.kind, r.receiver, r.name, r.qualifier,
                r.enclosing_ordinal, r.start_byte, r.end_byte, r.name_start, r.name_end,
                e.extractor, e.language, (r.name = ?1) AS exact, e.status, r.receiver_type, r.receiver_path, r.argument_count, r.receiver_class, r.plain_scope, r.import_ordinal
         FROM reference r CROSS JOIN extraction e ON e.id = r.extraction_id
         WHERE r.name = ?1 COLLATE NOCASE
           AND e.extractor IN (SELECT value FROM json_each(?2))
           AND e.status IN ('ok', 'partial')
           AND (?3 IS NULL OR e.language = ?3)
           AND EXISTS (
               SELECT 1 FROM content c
               JOIN file f ON f.content_hash = c.hash
               WHERE c.id = e.content_id AND f.generation_id = ?5
                 AND {LANGUAGE_PREDICATE})
         ORDER BY exact DESC, r.extraction_id, r.ordinal
         LIMIT ?4)
     {projection}
     ORDER BY p.exact DESC, p.extraction_id, p.ordinal";

const REFERENCE_PROJECTION: &str = "     SELECT p.kind, p.receiver, p.name, p.qualifier, p.enclosing_ordinal,
            p.start_byte, p.end_byte, p.name_start, p.name_end,
            p.extractor, p.language, p.extraction_id, p.ordinal,
            es.kind, es.name, es.container, es.start_byte, es.end_byte, es.name_start, es.name_end,
            p.status, es.extension_receiver, p.receiver_type, es.value_type, p.receiver_path, es.param_min, es.param_max, p.argument_count, p.receiver_class, p.plain_scope, p.import_ordinal, es.type_arity
     FROM picked p
     LEFT JOIN symbol es ON es.extraction_id = p.extraction_id AND es.ordinal = p.enclosing_ordinal";

/// A type declaration used to find methods and constructors in its other indexed parts.
pub struct PartialTypeQuery<'a> {
    /// Qualified name. Member containers must equal this value.
    pub qualified_name: &'a str,
    /// Declaration name.
    pub name: &'a str,
    /// Enclosing container. Absent when the qualified name is the bare name.
    pub container: Option<&'a str>,
    /// Declaration kind.
    pub kind: SymbolKind,
}
