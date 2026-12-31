//! Batch lookup for source-grounded, uniquely defined PHP route handlers.

use super::decode_range;
use crate::{
    GenerationId, Store, StoreError, deadline::Watchdog, extraction::bound_json_array,
    lookup::LANGUAGE_PREDICATE, read::published,
};
use rhumbly_core::{ByteRange, ContentHash, RelativePath, SymbolKind};
use rusqlite::{ToSql, params_from_iter};
use std::time::{Duration, Instant};

/// The exact, case-insensitive PHP definition name and container.
pub struct PhpDefinitionQuery<'a> {
    pub name: &'a str,
    pub container: Option<&'a str>,
    pub kind: SymbolKind,
}

/// A unique definition in the published generation.
pub struct PhpDefinition {
    pub query_index: usize,
    pub path: RelativePath,
    pub hash: ContentHash,
    pub range: ByteRange,
}

impl Store {
    /// Looks up a batch of PHP definitions, retaining only definitions with one published path.
    pub fn unique_php_definitions(
        &mut self,
        generation: GenerationId,
        queries: &[PhpDefinitionQuery<'_>],
        extractors: &[&str],
        timeout: Duration,
    ) -> Result<Option<Vec<PhpDefinition>>, StoreError> {
        let started = Instant::now();
        // Three parameters per definition plus two fixed parameters.
        if queries.is_empty() || queries.len() > 10_000 || timeout.is_zero() {
            return Ok(Some(Vec::new()));
        }
        let tx = self.connection.transaction()?;
        let watchdog = Watchdog::start(&tx, timeout)?;
        if published(&tx)?.is_none_or(|published| published.id != generation) {
            return Ok(None);
        }
        let extractors = bound_json_array(&tx, extractors)?;
        use std::fmt::Write as _;
        let mut values = String::new();
        for index in 0..queries.len() {
            let _ = write!(values, "({index},?,?,?),");
        }
        let sql = format!(
            "WITH pin AS (SELECT ?1 AS generation, ?2 AS extractors),
             requested(key, name, container, kind) AS (VALUES {})
             SELECT q.key, f.path, f.content_hash, s.start_byte, s.end_byte
             FROM requested q
             CROSS JOIN symbol s ON s.name = q.name COLLATE NOCASE
                 AND s.container IS q.container COLLATE NOCASE AND s.kind = q.kind
             CROSS JOIN extraction e ON e.id = s.extraction_id
             CROSS JOIN content c ON c.id = e.content_id
             CROSS JOIN file f ON f.content_hash = c.hash
             WHERE f.generation_id = (SELECT generation FROM pin) AND e.language = 'php'
                 AND e.extractor IN (SELECT value FROM json_each((SELECT extractors FROM pin)))
                 AND e.status IN ('ok', 'partial') AND {LANGUAGE_PREDICATE}
             GROUP BY q.key HAVING count(*) = 1",
            values.trim_end_matches(',')
        );
        let mut select = tx.prepare(&sql)?;
        let kinds: Vec<_> = queries.iter().map(|query| query.kind.as_str()).collect();
        let parameters = [&generation as &dyn ToSql, &extractors].into_iter().chain(
            queries
                .iter()
                .zip(&kinds)
                .flat_map(|(query, kind)| [&query.name as &dyn ToSql, &query.container, kind]),
        );
        if started.elapsed() >= timeout {
            return Err(StoreError::Interrupted);
        }
        let mut rows = select.query(params_from_iter(parameters))?;
        let mut results = Vec::new();
        while let Some(row) = rows.next()? {
            if let Some(range) = decode_range(row, 3) {
                results.push(PhpDefinition {
                    query_index: usize::try_from(row.get::<_, i64>(0)?)?,
                    path: RelativePath::new(row.get::<_, String>(1)?)?,
                    hash: ContentHash::new(row.get(2)?),
                    range,
                });
            }
        }
        drop(watchdog);
        Ok(Some(results))
    }
}
