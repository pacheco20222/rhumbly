//! Extracts names bound by imports and offered by exports for TypeScript, JavaScript and Python.
//!
//! Uses bounded, non-recursive Tree-sitter walks so hostile input cannot overflow the stack or
//! exceed the extraction budget.

mod go;
mod python;
mod rust;
mod script;
mod script_dynamic;
mod script_export;
mod script_exports;
mod script_require;

pub(crate) use python::is_overload_stub;

use crate::calls::plain_scope::scan::{Allowance, Range};
use rhumbly_core::{ByteRange, ExtractedImportName, Language, MAX_IMPORT_NAMES};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tree_sitter::Node;

const MAX_TEXT_BYTES: usize = 1024;

/// Local binding emitted by an import row, passed into `PlainScopes` so calls resolve to its
/// ordinal.
#[derive(Clone, Debug)]
pub(crate) struct ImportBinding {
    /// Row ordinal in [`ExtractedImportNames::rows`].
    pub(crate) ordinal: u32,
    /// Start byte of the import statement (used for Python `from x import *` ordering).
    pub(crate) start: usize,
    /// Bound local name (`a.b` for Python `import a.b`).
    pub(crate) name: String,
}

/// Output of the per-file import/export name pass.
#[derive(Default)]
pub(crate) struct ExtractedImportNames {
    pub(crate) rows: Vec<ExtractedImportName>,
    pub(crate) complete: bool,
    pub(crate) bindings: HashMap<Range, ImportBinding>,
}

/// Extracts import/export name rows for supported languages (TypeScript, JavaScript, Python, Go,
/// and the `use a::b as c` renames of Rust).
pub(crate) fn extract(
    language: Language,
    root: Node<'_>,
    source: &[u8],
    started: Instant,
    timeout: Duration,
) -> ExtractedImportNames {
    match language {
        Language::TypeScript | Language::JavaScript => {
            script::extract(root, source, started, timeout)
        }
        Language::Python => python::extract(root, source, started, timeout),
        Language::Go => go::extract(root, source, started, timeout),
        Language::Rust => rust::extract(root, source, started, timeout),
        _ => ExtractedImportNames::default(),
    }
}

/// Accumulator enforcing row caps, text limits and source-order invariants.
pub(super) struct Collector {
    pub(super) rows: Vec<ExtractedImportName>,
    pub(super) complete: bool,
    pub(super) bindings: HashMap<Range, ImportBinding>,
}

impl Collector {
    pub(super) fn new(root: Node<'_>) -> Self {
        Self {
            rows: Vec::new(),
            complete: !root.has_error(),
            bindings: HashMap::new(),
        }
    }

    pub(super) fn mark_incomplete(&mut self) {
        self.complete = false;
    }

    pub(super) fn push(
        &mut self,
        row: ExtractedImportName,
        binding: Option<(Range, usize)>,
    ) -> Option<u32> {
        if !valid_row(&row) {
            self.complete = false;
            return None;
        }
        if self.rows.len() >= MAX_IMPORT_NAMES {
            self.complete = false;
            return None;
        }
        let Ok(ordinal) = u32::try_from(self.rows.len()) else {
            self.complete = false;
            return None;
        };
        if let (Some((node_range, start)), Some(local)) = (binding, row.local.as_ref()) {
            self.bindings.insert(
                node_range,
                ImportBinding {
                    ordinal,
                    start,
                    name: local.clone(),
                },
            );
        }
        self.rows.push(row);
        Some(ordinal)
    }

    pub(super) fn finish(self) -> ExtractedImportNames {
        ExtractedImportNames {
            rows: self.rows,
            complete: self.complete,
            bindings: self.bindings,
        }
    }
}

pub(super) fn valid_text(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_TEXT_BYTES && !value.contains('\0')
}

fn valid_row(row: &ExtractedImportName) -> bool {
    !row.range.is_empty()
        && valid_text(&row.imported)
        && row
            .local
            .as_deref()
            .is_none_or(|v| valid_text(v) && v != "*")
        && row.exported.as_deref().is_none_or(valid_text)
        && row.module.as_deref().is_none_or(valid_text)
        && (row.local.is_some() || row.exported.is_some())
        && (row.exported.as_deref() != Some("*")
            || (row.imported == "*" && row.local.is_none() && row.module.is_some()))
        && (row.module.is_some() || (row.local.is_none() && row.imported != "*"))
}

pub(crate) fn node_range(node: Node<'_>) -> Option<ByteRange> {
    let start = u64::try_from(node.start_byte()).ok()?;
    let end = u64::try_from(node.end_byte()).ok()?;
    (end > start)
        .then(|| ByteRange::new(start, end).ok())
        .flatten()
}

pub(super) fn node_text<'a>(source: &'a [u8], node: Node<'_>) -> Option<&'a str> {
    if node.end_byte().saturating_sub(node.start_byte()) > MAX_TEXT_BYTES + 2 {
        return None;
    }
    let text = node.utf8_text(source).ok()?;
    valid_text(text).then_some(text)
}

pub(super) fn normalized_text(source: &[u8], node: Node<'_>) -> Option<String> {
    if node.end_byte().saturating_sub(node.start_byte()) > MAX_TEXT_BYTES * 2 {
        return None;
    }
    let raw = node.utf8_text(source).ok()?;
    if raw.contains('\0') {
        return None;
    }
    let compact: String = raw.split_whitespace().collect();
    valid_text(&compact).then_some(compact)
}

/// Extracts an unescaped single- or double-quoted JS/TS module specifier.
pub(super) fn string_specifier(source: &[u8], node: Node<'_>) -> Option<String> {
    if node.kind() != "string" || node.has_error() {
        return None;
    }
    if node.end_byte().saturating_sub(node.start_byte()) > MAX_TEXT_BYTES + 2 {
        return None;
    }
    let raw = node.utf8_text(source).ok()?;
    let quote = raw.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let inner = raw.strip_prefix(quote)?.strip_suffix(quote)?;
    if !valid_text(inner) || inner.contains(['\\', quote]) || inner.chars().any(char::is_control) {
        return None;
    }
    Some(inner.to_owned())
}

pub(super) fn new_allowance(started: Instant, timeout: Duration) -> Allowance {
    Allowance::new(started, timeout)
}
