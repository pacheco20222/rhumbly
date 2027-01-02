#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

#[path = "import_names/go.rs"]
mod go;
#[path = "import_names/ordinals.rs"]
mod ordinals;
#[path = "import_names/python.rs"]
mod python;
#[path = "import_names/script.rs"]
mod script;

use rhumbly_adapters::{ExtractLimits, extractor_for};
use rhumbly_core::{ExtractedImportName, Extraction, Language};

pub(crate) type Row<'a> = (Option<&'a str>, Option<&'a str>, &'a str, Option<&'a str>);

pub(crate) fn extract(language: Language, source: &str) -> Extraction {
    extractor_for(language)
        .extract(source.as_bytes(), &ExtractLimits::default())
        .expect("extract fixture")
}

pub(crate) fn rows(extraction: &Extraction) -> Vec<Row<'_>> {
    extraction.import_names.iter().map(row_tuple).collect()
}

fn row_tuple(row: &ExtractedImportName) -> Row<'_> {
    (
        row.local.as_deref(),
        row.exported.as_deref(),
        row.imported.as_str(),
        row.module.as_deref(),
    )
}

pub(crate) fn assert_rows(language: Language, source: &str, expected: &[Row<'_>], complete: bool) {
    let extraction = extract(language, source);
    assert_eq!(
        rows(&extraction),
        expected,
        "rows mismatch for {language:?}:\n{source}"
    );
    assert_eq!(
        extraction.import_names_complete, complete,
        "complete mismatch for {language:?}:\n{source}"
    );
    let mut previous_start = 0;
    for row in &extraction.import_names {
        assert!(!row.range.is_empty(), "empty range in {row:?}");
        assert!(
            row.range.end() <= source.len() as u64,
            "out-of-bounds range in {row:?}"
        );
        assert!(
            row.range.start() >= previous_start,
            "rows not in source order for:\n{source}"
        );
        previous_start = row.range.start();
    }
}

pub(crate) fn call_ordinals(language: Language, source: &str, name: &str) -> Vec<Option<u32>> {
    extract(language, source)
        .references
        .into_iter()
        .filter(|reference| reference.name == name)
        .map(|reference| reference.import_ordinal)
        .collect()
}

#[test]
fn extractor_ids_follow_output_changes() {
    assert_eq!(
        extractor_for(Language::TypeScript).id().as_str(),
        "rhumbly.treesitter.typescript/5"
    );
    assert_eq!(
        extractor_for(Language::JavaScript).id().as_str(),
        "rhumbly.treesitter.javascript/5"
    );
    assert_eq!(
        extractor_for(Language::Python).id().as_str(),
        "rhumbly.treesitter.python/5"
    );
    assert_eq!(
        extractor_for(Language::Rust).id().as_str(),
        "rhumbly.treesitter.rust/14"
    );
    assert_eq!(
        extractor_for(Language::CSharp).id().as_str(),
        "rhumbly.treesitter.csharp/23"
    );
    assert_eq!(
        extractor_for(Language::Php).id().as_str(),
        "rhumbly.treesitter.php/20"
    );
    assert_eq!(
        extractor_for(Language::Go).id().as_str(),
        "rhumbly.treesitter.go/4"
    );
}
