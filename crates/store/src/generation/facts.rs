use super::{GenerationEdge, GenerationFacts, GenerationId, GenerationSymbol};
use crate::{PublishedGeneration, StoreError, lookup::LANGUAGE_PREDICATE};
use rhumbly_core::{ContentHash, Revision};
use rusqlite::{OptionalExtension, Row, params};
use std::collections::HashSet;

mod candidates;
use candidates::read_candidate_edges;

const FACT_LIMIT: usize = 100_001;
const CANDIDATE_FAN_OUT_LIMIT: usize = 65;

pub(super) fn generation_facts(
    connection: &rusqlite::Connection,
    generation_id: GenerationId,
    compare_to: Option<GenerationId>,
) -> Result<Option<GenerationFacts>, StoreError> {
    let generation = connection
        .query_row(
            "SELECT id, revision, created_at_ms, file_count FROM generation WHERE id = ?1",
            [generation_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((id, revision, created_at_ms, file_count)) = generation else {
        return Ok(None);
    };
    let revision = revision.map(Revision::new).transpose()?;
    let generation = PublishedGeneration {
        id,
        revision,
        created_at_ms,
        file_count: u64::try_from(file_count)?,
    };
    let revision = generation.revision.as_ref().map(ToString::to_string);
    let (symbols, symbol_truncated) = read_symbols(connection, id, revision.as_deref())?;
    let (mut edges, edge_truncated) = read_edges(connection, id, revision.as_deref())?;
    let (candidates, candidate_truncated, candidate_fan_out_capped) =
        read_candidate_edges(connection, id, revision.as_deref(), compare_to)?;
    let verified_calls = edges
        .iter()
        .filter(|edge| edge.kind == "calls" && edge.certainty == "verified_static")
        .map(|edge| (edge.source_path.clone(), edge.source_start, edge.source_end))
        .collect::<HashSet<_>>();
    let candidates = candidates
        .into_iter()
        .filter(|candidate| {
            !verified_calls.contains(&(
                candidate.source_path.clone(),
                candidate.source_start,
                candidate.source_end,
            ))
        })
        .collect::<Vec<_>>();
    edges.extend(candidates);
    edges.sort_by(|left, right| {
        (
            &left.source_path,
            left.source_start,
            &left.kind,
            &left.target_symbol,
            &left.certainty,
        )
            .cmp(&(
                &right.source_path,
                right.source_start,
                &right.kind,
                &right.target_symbol,
                &right.certainty,
            ))
    });
    let mut incomplete_reasons = Vec::new();
    if candidate_fan_out_capped {
        incomplete_reasons.push(format!(
            "candidate fan-out capped: a call name has {CANDIDATE_FAN_OUT_LIMIT} or more definitions"
        ));
    }
    for (cut, facts) in [
        (symbol_truncated, "symbols"),
        (
            edge_truncated || (candidate_truncated && !candidate_fan_out_capped),
            "call edges",
        ),
    ] {
        if cut {
            incomplete_reasons.push(format!(
                "generation facts exceeded a collection limit: more than {} {facts}",
                FACT_LIMIT - 1
            ));
        }
    }
    Ok(Some(GenerationFacts {
        generation,
        symbols,
        edges,
        truncated: symbol_truncated || edge_truncated || candidate_truncated,
        incomplete_reasons,
        symbols_comparable: !symbol_truncated,
    }))
}

pub(super) fn decode_symbol(
    row: &Row<'_>,
    revision: Option<&str>,
) -> Result<GenerationSymbol, StoreError> {
    let hash: [u8; 32] = row.get(6)?;
    let signature = format!(
        "type={};params={:?}..{:?};arity={:?}",
        row.get::<_, Option<String>>(9)?.as_deref().unwrap_or(""),
        row.get::<_, Option<u8>>(10)?,
        row.get::<_, Option<u8>>(11)?,
        row.get::<_, Option<u8>>(12)?
    );
    Ok(GenerationSymbol {
        path: row.get(0)?,
        language: row.get(1)?,
        extractor: row.get(2)?,
        kind: row.get(3)?,
        name: row.get(4)?,
        container: row.get(5)?,
        file_hash: ContentHash::new(hash).to_string(),
        revision: revision.map(str::to_owned),
        start_byte: u64::try_from(row.get::<_, i64>(7)?)?,
        end_byte: u64::try_from(row.get::<_, i64>(8)?)?,
        signature,
    })
}

fn read_symbols(
    connection: &rusqlite::Connection,
    generation: GenerationId,
    revision: Option<&str>,
) -> Result<(Vec<GenerationSymbol>, bool), StoreError> {
    let sql = format!(
        "SELECT f.path, e.language, e.extractor, s.kind, s.name, s.container,
                f.content_hash, s.start_byte, s.end_byte, s.value_type,
                s.param_min, s.param_max, s.type_arity
         FROM file f
         JOIN content c ON c.hash = f.content_hash
         JOIN extraction e ON e.content_id = c.id
         JOIN symbol s ON s.extraction_id = e.id
         WHERE f.generation_id = ?1 AND e.status IN ('ok', 'partial')
           AND {LANGUAGE_PREDICATE}
         ORDER BY f.path COLLATE BINARY, e.language, e.extractor, s.start_byte, s.ordinal
         LIMIT ?2"
    );
    let mut statement = connection.prepare_cached(&sql)?;
    let limit = i64::try_from(FACT_LIMIT)?;
    let mut rows = statement.query(params![generation, limit])?;
    let mut symbols = Vec::new();
    while let Some(row) = rows.next()? {
        symbols.push(decode_symbol(row, revision)?);
    }
    let truncated = symbols.len() == FACT_LIMIT;
    symbols.truncate(FACT_LIMIT - 1);
    Ok((symbols, truncated))
}

fn read_edges(
    connection: &rusqlite::Connection,
    generation: GenerationId,
    revision: Option<&str>,
) -> Result<(Vec<GenerationEdge>, bool), StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT DISTINCT sf.path, e.source_file_hash, source_name.scip_symbol,
                e.source_start, e.source_end, e.kind, target_name.scip_symbol,
                tf.path, e.target_file_hash, e.target_start, e.target_end,
                e.certainty, si.extractor
         FROM semantic_edge e
         JOIN semantic_index si ON si.id = e.index_id
         JOIN semantic_symbol_name target_name
           ON target_name.index_id = e.index_id AND target_name.symbol_id = e.target_symbol_id
         LEFT JOIN semantic_symbol_name source_name
           ON source_name.index_id = e.index_id AND source_name.symbol_id = e.source_symbol_id
         JOIN file sf ON sf.generation_id = ?1 AND sf.content_hash = e.source_file_hash
         LEFT JOIN file tf ON tf.generation_id = ?1 AND tf.content_hash = e.target_file_hash
         ORDER BY sf.path COLLATE BINARY, e.source_start, e.kind, target_name.scip_symbol
         LIMIT ?2",
    )?;
    let limit = i64::try_from(FACT_LIMIT)?;
    let mut rows = statement.query(params![generation, limit])?;
    let mut edges = Vec::new();
    while let Some(row) = rows.next()? {
        edges.push(decode_edge(row, revision)?);
    }
    let truncated = edges.len() == FACT_LIMIT;
    edges.truncate(FACT_LIMIT - 1);
    Ok((edges, truncated))
}

fn decode_edge(row: &Row<'_>, revision: Option<&str>) -> Result<GenerationEdge, StoreError> {
    let source_hash: [u8; 32] = row.get(1)?;
    let target_hash = row.get::<_, Option<[u8; 32]>>(8)?;
    Ok(GenerationEdge {
        source_path: row.get(0)?,
        source_file_hash: ContentHash::new(source_hash).to_string(),
        source_symbol: row.get(2)?,
        source_start: u64::try_from(row.get::<_, i64>(3)?)?,
        source_end: u64::try_from(row.get::<_, i64>(4)?)?,
        kind: row.get(5)?,
        target_symbol: row.get(6)?,
        target_path: row.get(7)?,
        target_file_hash: target_hash.map(|hash| ContentHash::new(hash).to_string()),
        target_start: row
            .get::<_, Option<i64>>(9)?
            .map(u64::try_from)
            .transpose()?,
        target_end: row
            .get::<_, Option<i64>>(10)?
            .map(u64::try_from)
            .transpose()?,
        certainty: row.get(11)?,
        revision: revision.map(str::to_owned),
        extractor: row.get(12)?,
    })
}
