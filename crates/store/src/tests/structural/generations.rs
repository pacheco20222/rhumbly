//! Generation retention and diff facts across two retained generations.

use super::*;

#[test]
fn targeted_generation_symbols_never_leak_from_a_previous_generation() -> Result<(), StoreError> {
    let directory = tempdir().expect("create database directory");
    let mut store = Store::open(&directory.path().join("index.sqlite"))?;
    let first = publish_definition(&mut store)?;
    let path = RelativePath::new("source.rs")?;

    assert_eq!(
        store
            .generation_symbols_for_paths(first, std::slice::from_ref(&path))?
            .expect("first generation")
            .len(),
        1
    );

    let second = store.publish_generation(None, [])?;
    assert!(
        store
            .generation_symbols_for_paths(second, &[path])?
            .expect("second generation")
            .is_empty()
    );
    Ok(())
}

#[test]
fn diff_marks_older_generation_incomplete_after_extractor_set_changes() -> Result<(), StoreError> {
    let directory = tempdir().expect("create database directory");
    let mut store = Store::open(&directory.path().join("index.sqlite"))?;
    let first = publish_definition(&mut store)?;
    let (second, _) = store.publish_with_extractions(
        None,
        [record("source.rs", u64::try_from(FIXTURE_SOURCE_LEN)?)],
        &[],
        &HashSet::new(),
        &["replacement-extractor"],
    )?;

    let (older, _) = store
        .generation_pair_facts(first, second)?
        .expect("both generations retained");
    assert!(
        older
            .incomplete_reasons
            .iter()
            .any(|reason| reason == "extractor set changed between generations")
    );
    Ok(())
}

#[test]
fn diff_marks_candidate_fan_out_capped_when_a_reference_has_65_targets() -> Result<(), StoreError> {
    let directory = tempdir().expect("create database directory");
    let mut store = Store::open(&directory.path().join("index.sqlite"))?;
    let generation = publish_definition(&mut store)?;
    let extraction: i64 = store
        .connection
        .query_row("SELECT id FROM extraction", [], |row| row.get(0))?;
    for ordinal in 1..=65_i64 {
        store.connection.execute(
            "INSERT INTO symbol (extraction_id, ordinal, kind, name, start_byte, end_byte,
                                 name_start, name_end)
             VALUES (?1, ?2, 'function', 'Target', 0, 14, 3, 9)",
            rusqlite::params![extraction, ordinal],
        )?;
    }
    store.connection.execute(
        "INSERT INTO reference (extraction_id, ordinal, kind, name, receiver,
                                enclosing_ordinal, start_byte, end_byte, name_start, name_end)
         VALUES (?1, 0, 'call', 'Target', 'none', 0, 9, 14, 9, 12)",
        [extraction],
    )?;

    let facts = store
        .generation_facts(generation)?
        .expect("published generation");
    assert!(facts.truncated);
    assert!(
        facts
            .incomplete_reasons
            .iter()
            .any(|reason| reason.starts_with("candidate fan-out capped"))
    );
    Ok(())
}

#[test]
fn pair_skips_candidate_expansion_for_unchanged_sources_and_targets() -> Result<(), StoreError> {
    let directory = tempdir().expect("database directory");
    let mut store = Store::open(&directory.path().join("index.sqlite"))?;
    let first = publish_definition(&mut store)?;
    let extraction: i64 = store
        .connection
        .query_row("SELECT id FROM extraction", [], |row| row.get(0))?;
    store.connection.execute(
        "INSERT INTO reference (extraction_id, ordinal, kind, name, receiver,
                                enclosing_ordinal, start_byte, end_byte, name_start, name_end)
         VALUES (?1, 0, 'call', 'source', 'none', 0, 9, 14, 9, 12)",
        [extraction],
    )?;
    assert!(
        !store
            .generation_facts(first)?
            .expect("prior facts")
            .edges
            .is_empty()
    );
    let (second, _) = store.publish_with_extractions(
        None,
        [record("source.rs", u64::try_from(FIXTURE_SOURCE_LEN)?)],
        &[],
        &HashSet::new(),
        CURRENT_EXTRACTORS,
    )?;
    let (before, after) = store
        .generation_pair_facts(first, second)?
        .expect("retained pair");
    assert!(before.edges.is_empty());
    assert!(after.edges.is_empty());
    Ok(())
}
