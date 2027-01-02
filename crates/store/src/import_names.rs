use crate::{CallSnapshot, StoreError, extraction::valid_text};
use rhumbly_core::{
    ByteRange, ExtractedImportName, Language, MAX_IMPORT_NAMES, RelativePath, language_for_path,
};
use rusqlite::{Connection, OptionalExtension, params};

/// Import and export name bindings stored for one file of a pinned generation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportNames {
    /// Stored rows in ascending ordinal order, bounded by [`MAX_IMPORT_NAMES`].
    pub rows: Vec<StoredImportName>,
    /// Whether every import and export of the file is represented in `rows`.
    pub complete: bool,
}

/// One stored row from the `import_name` table.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredImportName {
    /// Extraction-local ordinal referenced by `reference.import_ordinal`.
    pub ordinal: u32,
    /// Name bound in the file, if any.
    pub local: Option<String>,
    /// Name under which the file offers the binding (`"*"` for `export * from`), if any.
    pub exported: Option<String>,
    /// Name in the imported module (`"*"` for the module itself), or local name for local exports.
    pub imported: String,
    /// Module specifier as written, or `None` for an export of a name declared in this file.
    pub module: Option<String>,
    /// Source range covering the specifier or declared name.
    pub range: ByteRange,
}

/// A file that binds an imported name under another local name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportAliasRow {
    pub path: RelativePath,
    /// Extraction-local ordinal referenced by `reference.import_ordinal`.
    pub ordinal: u32,
    pub local: String,
    pub imported: String,
    pub module: String,
}

/// Validates every row against schema 14 CHECK constraints and bounds before publication.
///
/// Invalid rows and rows past [`MAX_IMPORT_NAMES`] are dropped, `complete` becomes false, and the
/// returned remap table maps each original ordinal to its dense stored ordinal (or `None` when
/// dropped) so callers can update or clear `reference.import_ordinal`.
pub(crate) fn sanitize(
    rows: Vec<ExtractedImportName>,
    mut complete: bool,
    source_len: usize,
) -> (Vec<ExtractedImportName>, bool, Vec<Option<u32>>) {
    let mut kept = Vec::with_capacity(rows.len().min(MAX_IMPORT_NAMES));
    let mut remap = Vec::with_capacity(rows.len());
    for row in rows {
        if kept.len() < MAX_IMPORT_NAMES && valid_row(&row, source_len) {
            let ordinal = u32::try_from(kept.len()).ok();
            remap.push(ordinal);
            kept.push(row);
        } else {
            complete = false;
            remap.push(None);
        }
    }
    (kept, complete, remap)
}

fn valid_row(row: &ExtractedImportName, source_len: usize) -> bool {
    let range_ok = !row.range.is_empty()
        && i64::try_from(row.range.end()).is_ok()
        && usize::try_from(row.range.end()).is_ok_and(|end| end <= source_len);
    let local_ok = row
        .local
        .as_deref()
        .is_none_or(|value| valid_text(value, 1024) && value != "*");
    let exported_ok = row
        .exported
        .as_deref()
        .is_none_or(|value| valid_text(value, 1024));
    let imported_ok = valid_text(&row.imported, 1024);
    let module_ok = row
        .module
        .as_deref()
        .is_none_or(|value| valid_text(value, 1024));
    let has_target = row.local.is_some() || row.exported.is_some();
    let star_export_ok = row.exported.as_deref() != Some("*")
        || (row.imported == "*" && row.local.is_none() && row.module.is_some());
    let local_export_ok = row.module.is_some() || (row.local.is_none() && row.imported != "*");
    range_ok
        && local_ok
        && exported_ok
        && imported_ok
        && module_ok
        && has_target
        && star_export_ok
        && local_export_ok
}

pub(crate) fn insert(
    connection: &Connection,
    extraction_id: i64,
    rows: &[ExtractedImportName],
) -> Result<(), StoreError> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut statement = connection.prepare_cached(
        "INSERT INTO import_name
             (extraction_id, ordinal, local, exported, imported, module, start_byte, end_byte)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for (ordinal, row) in rows.iter().enumerate() {
        statement.execute(params![
            extraction_id,
            i64::try_from(ordinal)?,
            row.local,
            row.exported,
            row.imported,
            row.module,
            i64::try_from(row.range.start())?,
            i64::try_from(row.range.end())?,
        ])?;
    }
    Ok(())
}

impl CallSnapshot<'_> {
    /// Whether `path` exists as a published file in the pinned generation.
    pub fn has_file(&self, path: &str) -> Result<bool, StoreError> {
        self.check_deadline()?;
        if usize::try_from(self.generation.file_count) == Ok(self.files.len()) {
            return Ok(self
                .files
                .binary_search_by(|file| file.path.as_str().cmp(path))
                .is_ok());
        }
        let mut statement = self.connection().prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM file WHERE generation_id = ?1 AND path = ?2)",
        )?;
        Ok(statement.query_row(params![self.generation.id, path], |row| row.get(0))?)
    }

    /// Reads the stored import/export name bindings for one published file in the pinned
    /// generation, in ordinal order, bounded by [`MAX_IMPORT_NAMES`].
    ///
    /// Returns `None` when the file is not in the generation or has no extraction from a current
    /// extractor.
    pub fn import_names(&self, path: &RelativePath) -> Result<Option<ImportNames>, StoreError> {
        let Some(language) = language_for_path(path) else {
            return Ok(None);
        };
        let mut head = self.connection().prepare_cached(
            "SELECT e.id, e.import_names_complete
             FROM file f
             CROSS JOIN content c ON c.hash = f.content_hash
             CROSS JOIN extraction e ON e.content_id = c.id
             WHERE f.generation_id = ?1 AND f.path = ?2 AND e.language = ?3
               AND e.extractor IN (SELECT value FROM json_each(?4))
               AND e.status IN ('ok', 'partial')
             LIMIT 1",
        )?;
        let Some((extraction_id, complete_flag)) = head
            .query_row(
                params![
                    self.generation.id,
                    path.as_str(),
                    language.as_str(),
                    self.extractors(),
                ],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let mut statement = self.connection().prepare_cached(
            "SELECT ordinal, local, exported, imported, module, start_byte, end_byte
             FROM import_name
             WHERE extraction_id = ?1
             ORDER BY ordinal
             LIMIT ?2",
        )?;
        let mut cursor =
            statement.query(params![extraction_id, i64::try_from(MAX_IMPORT_NAMES)?])?;
        let mut rows = Vec::new();
        while let Some(row) = cursor.next()? {
            rows.push(StoredImportName {
                ordinal: row.get(0)?,
                local: row.get(1)?,
                exported: row.get(2)?,
                imported: row.get(3)?,
                module: row.get(4)?,
                range: ByteRange::new(
                    u64::try_from(row.get::<_, i64>(5)?)?,
                    u64::try_from(row.get::<_, i64>(6)?)?,
                )?,
            });
        }
        Ok(Some(ImportNames {
            rows,
            complete: complete_flag != 0,
        }))
    }

    /// Imports of `language` that rename what they import, in file and ordinal order. At most
    /// `limit` rows are read.
    pub fn import_aliases(
        &self,
        language: Language,
        limit: usize,
    ) -> Result<Vec<ImportAliasRow>, StoreError> {
        self.check_deadline()?;
        let mut statement = self.connection().prepare_cached(
            "SELECT f.path, n.ordinal, n.local, n.imported, n.module
             FROM file f
             CROSS JOIN content c ON c.hash = f.content_hash
             CROSS JOIN extraction e ON e.content_id = c.id
             CROSS JOIN import_name n ON n.extraction_id = e.id
             WHERE f.generation_id = ?1 AND e.language = ?2
               AND e.extractor IN (SELECT value FROM json_each(?3))
               AND e.status IN ('ok', 'partial')
               AND n.local <> n.imported AND n.imported <> '*' AND n.module IS NOT NULL
             ORDER BY f.path, n.ordinal
             LIMIT ?4",
        )?;
        let mut cursor = statement.query(params![
            self.generation.id,
            language.as_str(),
            self.extractors(),
            i64::try_from(limit).unwrap_or(i64::MAX),
        ])?;
        let mut rows = Vec::new();
        while let Some(row) = cursor.next()? {
            let path = RelativePath::new(row.get::<_, String>(0)?)?;
            if language_for_path(&path) != Some(language) {
                continue;
            }
            rows.push(ImportAliasRow {
                path,
                ordinal: row.get(1)?,
                local: row.get(2)?,
                imported: row.get(3)?,
                module: row.get(4)?,
            });
        }
        Ok(rows)
    }
}
