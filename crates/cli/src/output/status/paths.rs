use super::super::{Notices, Output, OutputFormat, escaped, short_revision};
use rhumbly_adapters::LineRange;
use rhumbly_core::{Freshness, RelativePath, Revision};
use rhumbly_index::{FileStatus, FileStatusState, GenerationId, PathStatusReport};
use serde::Serialize;
use std::{fmt::Write as _, io::Write};

impl<W: Write> Output<W> {
    pub(crate) fn status_paths(&mut self, report: &PathStatusReport) -> anyhow::Result<()> {
        let fields = StatusPathsFields::from(report);
        let compact = match self.format() {
            OutputFormat::Compact => render_compact(report),
            OutputFormat::Json | OutputFormat::Jsonl => String::new(),
        };
        let notices = Notices::from(
            report
                .generation
                .is_none()
                .then(|| rhumbly_search::NO_INDEX_NOTICE.to_owned()),
        );
        self.emit_with(
            "rhumbly.status_paths.v1",
            &notices,
            fields,
            format_args!("{compact}"),
        )
    }
}

#[derive(Serialize)]
struct StatusPathsFields<'a> {
    generation: Option<GenerationId>,
    revision: Option<&'a Revision>,
    files: Vec<FileStatusFields<'a>>,
}

#[derive(Serialize)]
struct FileStatusFields<'a> {
    path: &'a RelativePath,
    state: FileStatusState,
    freshness: Freshness,
    language: Option<&'static str>,
    extractor: Option<&'a str>,
    unparsed_lines: &'a [LineRange],
    unparsed_truncated: bool,
    reason: Option<&'a str>,
}

impl<'a> From<&'a PathStatusReport> for StatusPathsFields<'a> {
    fn from(report: &'a PathStatusReport) -> Self {
        Self {
            generation: report.generation,
            revision: report.revision.as_ref(),
            files: report.files.iter().map(FileStatusFields::from).collect(),
        }
    }
}

impl<'a> From<&'a FileStatus> for FileStatusFields<'a> {
    fn from(file: &'a FileStatus) -> Self {
        Self {
            path: &file.path,
            state: file.state,
            freshness: file.freshness,
            language: file.language,
            extractor: file.extractor.as_deref(),
            unparsed_lines: &file.unparsed_lines,
            unparsed_truncated: file.unparsed_truncated,
            reason: file.reason.as_deref(),
        }
    }
}

fn render_compact(report: &PathStatusReport) -> String {
    let count = report.files.len();
    let noun = if count == 1 { "file" } else { "files" };
    let generation = report
        .generation
        .map_or_else(|| "-".to_owned(), |id| id.to_string());
    let mut out = format!(
        "status of {count} {noun}  generation {generation}  rev {}",
        short_revision(report.revision.as_ref()),
    );
    for file in &report.files {
        out.push('\n');
        write_file_line(&mut out, file);
    }
    out
}

fn write_file_line(out: &mut String, file: &FileStatus) {
    let path = escaped(file.path.as_str());
    match file.state {
        FileStatusState::Complete => {
            let _ = write!(out, "{path}  complete");
        }
        FileStatusState::Partial => write_partial(out, &path, file),
        FileStatusState::Changed => {
            let _ = write!(out, "{path}  changed since the index");
        }
        FileStatusState::Deleted => {
            let _ = write!(out, "{path}  deleted since the index");
        }
        FileStatusState::TextOnly => {
            let _ = write!(out, "{path}  text only, no symbols for this file type");
        }
        FileStatusState::NotIndexed => {
            let reason = file.reason.as_deref().map(escaped).unwrap_or_default();
            let _ = write!(out, "{path}  not indexed: {reason}");
        }
        FileStatusState::NotExtracted => {
            let reason = file.reason.as_deref().map(escaped).unwrap_or_default();
            let _ = write!(out, "{path}  not extracted: {reason}");
        }
    }
}

fn write_partial(out: &mut String, path: &str, file: &FileStatus) {
    if !file.unparsed_lines.is_empty() {
        let one_line = matches!(file.unparsed_lines[..], [range] if range.start == range.end);
        let label = if one_line { "line" } else { "lines" };
        let _ = write!(out, "{path}  partial  {label} ");
        for (index, range) in file.unparsed_lines.iter().enumerate() {
            if index > 0 {
                out.push_str(", ");
            }
            if range.start == range.end {
                let _ = write!(out, "{}", range.start);
            } else {
                let _ = write!(out, "{}-{}", range.start, range.end);
            }
        }
        if file.unparsed_truncated {
            out.push_str(", ...");
        }
        out.push_str(" not parsed");
    } else if let Some(reason) = file.reason.as_deref() {
        let _ = write!(out, "{path}  partial  {}", escaped(reason));
    } else {
        let _ = write!(out, "{path}  partial");
    }
}
