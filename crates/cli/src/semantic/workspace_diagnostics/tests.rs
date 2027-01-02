//! The output budget is a hard limit: files are dropped whole until the report fits.
#![allow(clippy::expect_used)]

use super::{Coverage, Sweep, emit};
use crate::{Output, output::OutputFormat};
use rhumbly_adapters::lsp_live::LspDiagnosticsResult;
use rhumbly_core::RelativePath;
use std::collections::BTreeMap;

const FILES: usize = 20;

fn sweep(format: OutputFormat) -> Sweep<'static> {
    let files = (0..FILES)
        .map(|index| {
            let path = RelativePath::new(format!("src/file_{index:02}.rs")).expect("path");
            let result = LspDiagnosticsResult {
                diagnostics: Vec::new(),
                rejected_diagnostics: index + 1,
                source: None,
                truncated: false,
                unsupported: false,
            };
            (path, result)
        })
        .collect();
    Sweep {
        format,
        remaining_file_bytes: usize::MAX,
        revision: None,
        base_revision: None,
        path: None,
        scope: None,
        files,
        coverage: BTreeMap::from([("rust", Coverage::default())]),
        left_out: None,
        truncated: false,
        hide_likely_false: false,
        likely_false: 0,
    }
}

fn encode(format: OutputFormat, budget: usize) -> anyhow::Result<Vec<u8>> {
    let mut output = Output::new(Vec::new(), format);
    emit(&mut output, sweep(format), budget)?;
    Ok(output.into_writer())
}

#[test]
fn reports_over_budget_drop_whole_files_and_fit_in_every_format() {
    for (name, format) in [
        ("compact", OutputFormat::Compact),
        ("json", OutputFormat::Json),
        ("jsonl", OutputFormat::Jsonl),
    ] {
        let full = encode(format, usize::MAX).expect("full report");
        let budget = full.len() / 2;
        let bytes = encode(format, budget).expect("truncated report");
        assert!(bytes.len() <= budget, "{name}: {} > {budget}", bytes.len());
        let text = String::from_utf8(bytes).expect("utf-8");
        if matches!(format, OutputFormat::Compact) {
            assert!(text.contains("(truncated)"), "{text}");
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(text.trim()).expect("one json value");
        assert_eq!(value["truncated"], true, "{value}");
        let kept = value["files"].as_object().expect("files").len();
        assert!(kept > 0 && kept < FILES, "{name}: kept {kept}");
        // Whole files are dropped from the end, never split.
        assert!((0..kept).all(|index| text.contains(&format!("file_{index:02}"))));
    }
}

#[test]
fn a_budget_smaller_than_the_metadata_is_an_error() {
    let error = encode(OutputFormat::Json, 16).expect_err("budget too small");
    assert!(error.to_string().contains("exceeds --budget"), "{error}");
}
