//! Definitions whose name or container spells one of a few word stems.

use super::CallSnapshot;
use crate::{
    StoreError,
    extraction::bound_json_array,
    lookup::{LANGUAGE_PREDICATE, PublishedPath},
    symbols::SymbolRow,
};
use rhumbly_core::{ContentHash, Language, RelativePath};
use rusqlite::params;

use super::DefinitionScan;

/// Parameters: `?1` generation, `?2` extractor JSON array, `?3` language or NULL, `?4` lowercase
/// stem JSON array, `?5` limit. Modules and namespaces wrap whole files, so they are left out.
const DEFINITIONS_CONTAINING: &str = "SELECT s.kind, s.name, s.container, s.start_byte,
            s.end_byte, s.name_start, s.name_end, e.extractor, e.language, e.id, s.ordinal,
            f.content_hash, f.path AS path, e.status, s.extension_receiver, s.value_type,
            s.param_min, s.param_max, s.type_arity, NULL AS owner_type_arity
     FROM symbol s
     CROSS JOIN extraction e ON e.id = s.extraction_id
     CROSS JOIN content c ON c.id = e.content_id
     CROSS JOIN file f ON f.content_hash = c.hash
     WHERE f.generation_id = ?1
       AND e.extractor IN (SELECT value FROM json_each(?2))
       AND e.status IN ('ok', 'partial')
       AND (?3 IS NULL OR e.language = ?3)
       AND {LANGUAGE_PREDICATE}
       AND s.kind NOT IN ('module', 'namespace')
       AND EXISTS (
           SELECT 1 FROM json_each(?4) AS stem
           WHERE instr(lower(s.name), stem.value) > 0
              OR instr(lower(coalesce(s.container, '')), stem.value) > 0)
     ORDER BY f.path COLLATE BINARY, s.start_byte
     LIMIT ?5";

impl CallSnapshot<'_> {
    /// Lists definitions whose name or container contains one of the lowercase `stems`, in path
    /// and source order. At most `limit` rows are read; `cap_hit` reports that it was reached.
    pub fn definitions_containing(
        &self,
        stems: &[String],
        language: Option<Language>,
        limit: usize,
    ) -> Result<DefinitionScan, StoreError> {
        let stems: Vec<&str> = stems.iter().map(String::as_str).collect();
        let stems = bound_json_array(self.connection, &stems)?;
        let sql = DEFINITIONS_CONTAINING.replace("{LANGUAGE_PREDICATE}", LANGUAGE_PREDICATE);
        let mut statement = self.connection.prepare_cached(&sql)?;
        let mut rows = statement.query(params![
            self.generation.id,
            self.extractors,
            language.map(Language::as_str),
            stems,
            i64::try_from(limit)?,
        ])?;
        let mut scan = DefinitionScan::default();
        while let Some(row) = rows.next()? {
            let published = PublishedPath {
                path: RelativePath::new(row.get::<_, String>("path")?)?,
                hash: ContentHash::new(row.get("content_hash")?),
            };
            match SymbolRow::decode(row) {
                Ok(decoded) => scan.definitions.push(decoded.call_definition(&published)),
                Err(_) => scan.invalid += 1,
            }
        }
        scan.cap_hit = scan.definitions.len() + scan.invalid == limit;
        Ok(scan)
    }
}
