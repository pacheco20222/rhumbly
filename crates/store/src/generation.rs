mod facts;

use crate::{
    GenerationId, PublishedGeneration, Store, StoreError, deadline::Watchdog,
    lookup::LANGUAGE_PREDICATE,
};
use rhumbly_core::RelativePath;
use rusqlite::{OptionalExtension, params_from_iter, types::Value};
use std::{collections::BTreeSet, time::Duration};

/// Source-grounded facts read from one retained generation.
#[derive(Debug)]
pub struct GenerationFacts {
    /// Generation metadata.
    pub generation: PublishedGeneration,
    /// Definitions in the generation, ordered by path and source range.
    pub symbols: Vec<GenerationSymbol>,
    /// Imported semantic edges whose source belongs to the generation.
    pub edges: Vec<GenerationEdge>,
    /// Whether either bounded fact collection was truncated.
    pub truncated: bool,
    /// Reasons this generation may be incomplete for comparison.
    pub incomplete_reasons: Vec<String>,
    /// Whether the symbols can be compared even when the edges cannot.
    pub symbols_comparable: bool,
}

/// A structural definition suitable for stable-identity comparisons.
#[derive(Debug)]
pub struct GenerationSymbol {
    /// Repository-relative source path.
    pub path: String,
    /// Extractor language.
    pub language: String,
    /// Versioned extractor identity.
    pub extractor: String,
    /// Definition kind.
    pub kind: String,
    /// Unqualified declaration name.
    pub name: String,
    /// Enclosing declaration.
    pub container: Option<String>,
    /// File digest grounding the range.
    pub file_hash: String,
    /// Git revision of the generation, when available.
    pub revision: Option<String>,
    /// Half-open source range.
    pub start_byte: u64,
    /// Half-open source range.
    pub end_byte: u64,
    /// Extracted signature details available in the schema.
    pub signature: String,
}

/// An imported semantic relationship with its original certainty.
#[derive(Debug)]
pub struct GenerationEdge {
    /// Source path, when the source hash is published in this generation.
    pub source_path: String,
    /// Source file hash.
    pub source_file_hash: String,
    /// Generation revision, when available.
    pub revision: Option<String>,
    /// Semantic extractor identity.
    pub extractor: String,
    /// Source declaration spelling.
    pub source_symbol: Option<String>,
    /// Source range.
    pub source_start: u64,
    /// Source range.
    pub source_end: u64,
    /// Semantic relationship kind.
    pub kind: String,
    /// Target symbol spelling.
    pub target_symbol: String,
    /// Target path when resolved in this generation.
    pub target_path: Option<String>,
    /// Target file hash, when the edge resolves to a definition.
    pub target_file_hash: Option<String>,
    /// Target definition start.
    pub target_start: Option<u64>,
    /// Target definition end.
    pub target_end: Option<u64>,
    /// Evidence certainty from the imported semantic index.
    pub certainty: String,
}

impl Store {
    /// Reads definitions only from requested paths in one retained generation.
    pub fn generation_symbols_for_paths(
        &mut self,
        generation_id: GenerationId,
        paths: &[RelativePath],
    ) -> Result<Option<Vec<GenerationSymbol>>, StoreError> {
        let tx = self.connection.transaction()?;
        let watchdog = Watchdog::start(&tx, Duration::from_secs(30))?;
        let generation: Option<(GenerationId, Option<String>)> = tx
            .query_row(
                "SELECT id, revision FROM generation WHERE id = ?1",
                [generation_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((_, revision)) = generation else {
            drop(watchdog);
            tx.commit()?;
            return Ok(None);
        };
        let mut symbols = Vec::new();
        for chunk in paths.chunks(400) {
            if chunk.is_empty() {
                continue;
            }
            let placeholders = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "SELECT f.path, e.language, e.extractor, s.kind, s.name, s.container,
                        f.content_hash, s.start_byte, s.end_byte, s.value_type,
                        s.param_min, s.param_max, s.type_arity
                 FROM file f
                 JOIN content c ON c.hash = f.content_hash
                 JOIN extraction e ON e.content_id = c.id
                 JOIN symbol s ON s.extraction_id = e.id
                 WHERE f.generation_id = ?1 AND f.path IN ({placeholders})
                   AND e.status IN ('ok', 'partial') AND {LANGUAGE_PREDICATE}
                 ORDER BY f.path COLLATE BINARY, e.language, e.extractor, s.start_byte, s.ordinal
                 LIMIT ?{}",
                chunk.len() + 2
            );
            let mut statement = tx.prepare(&sql)?;
            let mut values = Vec::with_capacity(chunk.len() + 2);
            values.push(Value::Integer(generation_id));
            values.extend(
                chunk
                    .iter()
                    .map(|path| Value::Text(path.as_str().to_owned())),
            );
            values.push(Value::Integer(i64::try_from(
                100_001_usize.saturating_sub(symbols.len()),
            )?));
            let mut rows = statement.query(params_from_iter(values.iter()))?;
            while let Some(row) = rows.next()? {
                symbols.push(facts::decode_symbol(row, revision.as_deref())?);
                if symbols.len() > 100_000 {
                    return Err(StoreError::GenerationFactLimit);
                }
            }
        }
        drop(watchdog);
        tx.commit()?;
        Ok(Some(symbols))
    }

    /// Reads one generation by ID. A collected or unknown ID returns `None`.
    ///
    /// Fact collections are capped at 100,000 rows each; the flag is set if more
    /// rows exist so callers cannot mistake a partial comparison for a complete one.
    pub fn generation_facts(
        &mut self,
        generation_id: GenerationId,
    ) -> Result<Option<GenerationFacts>, StoreError> {
        let tx = self.connection.transaction()?;
        let watchdog = Watchdog::start(&tx, Duration::from_secs(30))?;
        let facts = facts::generation_facts(&tx, generation_id, None)?;
        drop(watchdog);
        tx.commit()?;
        Ok(facts)
    }

    /// Reads two generations in one SQLite snapshot for a consistent comparison.
    pub fn generation_pair_facts(
        &mut self,
        from: GenerationId,
        to: GenerationId,
    ) -> Result<Option<(GenerationFacts, GenerationFacts)>, StoreError> {
        let tx = self.connection.transaction()?;
        let watchdog = Watchdog::start(&tx, Duration::from_secs(30))?;
        let extractors_changed = extractor_sets_differ(&tx, from, to)?;
        let semantic_present: bool =
            tx.query_row("SELECT EXISTS(SELECT 1 FROM semantic_edge)", [], |row| {
                row.get(0)
            })?;
        let restrict_candidates = !extractors_changed && !semantic_present;
        let before = facts::generation_facts(&tx, from, restrict_candidates.then_some(to))?;
        let after = facts::generation_facts(&tx, to, restrict_candidates.then_some(from))?;
        let (before, after) = match (before, after) {
            (Some(mut before), Some(after)) => {
                if extractors_changed {
                    before.symbols_comparable = false;
                    before
                        .incomplete_reasons
                        .push("extractor set changed between generations".to_owned());
                }
                if semantic_indexes_postdate(&tx, from)? {
                    before.incomplete_reasons.push(
                        "semantic indexes were imported after the older generation".to_owned(),
                    );
                }
                (Some(before), Some(after))
            }
            (before, after) => (before, after),
        };
        drop(watchdog);
        tx.commit()?;
        Ok(before.zip(after))
    }

    /// Returns retained generation IDs in ascending order.
    pub fn generation_ids(&self) -> Result<Vec<GenerationId>, StoreError> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT id FROM generation ORDER BY id")?;
        let mut rows = statement.query([])?;
        let mut generations = Vec::new();
        while let Some(row) = rows.next()? {
            generations.push(row.get(0)?);
        }
        Ok(generations)
    }
}

fn extractor_sets_differ(
    connection: &rusqlite::Connection,
    from: GenerationId,
    to: GenerationId,
) -> Result<bool, StoreError> {
    let before = extractor_inventory(connection, from)?;
    let after = extractor_inventory(connection, to)?;
    Ok(before != after && (!before.is_empty() || !after.is_empty()))
}

fn extractor_inventory(
    connection: &rusqlite::Connection,
    generation: GenerationId,
) -> Result<BTreeSet<String>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT extractor FROM generation_extractor
         WHERE generation_id = ?1 ORDER BY extractor",
    )?;
    let rows = statement.query_map([generation], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn semantic_indexes_postdate(
    connection: &rusqlite::Connection,
    generation: GenerationId,
) -> Result<bool, StoreError> {
    Ok(connection.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM semantic_index si
             JOIN generation g ON g.id = ?1
             WHERE si.imported_at_ms > g.created_at_ms
         )",
        [generation],
        |row| row.get(0),
    )?)
}
