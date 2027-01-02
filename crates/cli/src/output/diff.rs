use super::{Output, OutputFormat, escaped};
use serde_json::Value;
use std::{fmt::Write as _, io::Write};

impl<W: Write> Output<W> {
    pub(crate) fn diff(
        &mut self,
        mut report: Value,
        budget: usize,
        limit: usize,
    ) -> anyhow::Result<()> {
        let compact = matches!(self.format, OutputFormat::Compact);
        let total = result_count(&report, compact);
        let incomplete = report["truncated"] == true;
        let limited = report["truncated_reasons"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|reason| {
                reason
                    .as_str()
                    .is_some_and(|text| text.ends_with("--limit"))
            });
        if limited {
            let advice = if limit < crate::diff::MAX_DIFF_LIMIT {
                "raise --limit"
            } else {
                "review coverage"
            };
            set_notice(&mut report, total, total, incomplete, advice);
        }
        let mut bytes = self.encode_diff(&report)?;
        if bytes.len() >= budget && report["status"] != "unavailable" {
            let advice = if bytes.len() < crate::diff::MAX_DIFF_BUDGET {
                if limited {
                    format!("use --budget {} and raise --limit", bytes.len() + 1)
                } else {
                    format!("use --budget {}", bytes.len() + 1)
                }
            } else {
                "narrow the query".to_owned()
            };
            bytes = self.fit_diff(&report, budget, total, incomplete, &advice)?;
        }
        anyhow::ensure!(
            bytes.len() < budget,
            "diff byte budget cannot fit the report"
        );
        bytes.push(b'\n');
        self.write_encoded(&bytes)
    }

    fn encode_diff(&self, report: &Value) -> anyhow::Result<Vec<u8>> {
        match self.format {
            OutputFormat::Compact => Ok(compact(report).into_bytes()),
            OutputFormat::Json | OutputFormat::Jsonl => Ok(serde_json::to_vec(report)?),
        }
    }

    fn fit_diff(
        &self,
        report: &Value,
        budget: usize,
        total: usize,
        incomplete: bool,
        advice: &str,
    ) -> anyhow::Result<Vec<u8>> {
        let compact = matches!(self.format, OutputFormat::Compact);
        let collections = [
            ("symbols", "changed"),
            ("symbols", "added"),
            ("symbols", "removed"),
            ("edges", "added"),
            ("edges", "removed"),
        ];
        let mut packed = report.clone();
        packed["truncated"] = Value::Bool(true);
        for (section, field) in collections {
            packed[section][field] = Value::Array(Vec::new());
        }
        for (section, field) in collections {
            let Some(items) = report[section][field].as_array() else {
                continue;
            };
            let (mut low, mut high) = (0, items.len());
            while low < high {
                let count = low + (high - low).div_ceil(2);
                packed[section][field] = Value::Array(items[..count].to_vec());
                crate::diff::summarize_files(&mut packed);
                let shown = result_count(&packed, compact);
                set_notice(&mut packed, shown, total, incomplete, advice);
                if self.encode_diff(&packed)?.len() < budget {
                    low = count;
                } else {
                    high = count - 1;
                }
            }
            packed[section][field] = Value::Array(items[..low].to_vec());
        }
        crate::diff::summarize_files(&mut packed);
        let shown = result_count(&packed, compact);
        set_notice(&mut packed, shown, total, incomplete, advice);
        self.encode_diff(&packed)
    }
}

fn result_count(report: &Value, compact: bool) -> usize {
    let count = |section: &str, key: &str| report[section][key].as_array().map_or(0, Vec::len);
    let symbols =
        count("symbols", "added") + count("symbols", "removed") + count("symbols", "changed");
    if compact {
        symbols
    } else {
        symbols + count("edges", "added") + count("edges", "removed")
    }
}

fn set_notice(report: &mut Value, shown: usize, total: usize, incomplete: bool, advice: &str) {
    let minimum = if incomplete { "at least " } else { "" };
    report["notices"] = serde_json::json!([format!(
        "showing {shown} of {minimum}{total} changes; {advice}"
    )]);
}

fn compact(report: &Value) -> String {
    let mut text = String::new();
    if let Some(notices) = report["notices"].as_array() {
        for notice in notices.iter().filter_map(Value::as_str) {
            let _ = writeln!(text, "{notice}");
        }
    }
    let _ = write!(
        text,
        "diff: generations {} → {} ({})",
        report["from_generation"].as_i64().unwrap_or_default(),
        report["to_generation"].as_i64().unwrap_or_default(),
        report["status"].as_str().unwrap_or("unknown")
    );
    for (category, key) in [
        ("added", "added"),
        ("removed", "removed"),
        ("changed", "changed"),
    ] {
        if let Some(items) = report["symbols"][key].as_array() {
            for item in items {
                let path = item["path"]
                    .as_str()
                    .or(item["after"]["path"].as_str())
                    .unwrap_or("");
                let name = item["name"]
                    .as_str()
                    .or(item["after"]["name"].as_str())
                    .unwrap_or("");
                let _ = write!(
                    text,
                    "\nsymbol {category} {} {}",
                    escaped(name),
                    escaped(path)
                );
            }
        }
    }
    causes(&mut text, report);
    text
}

/// Why the comparison is partial, and what to do about it.
fn causes(text: &mut String, report: &Value) {
    let reasons = |key: &str| {
        report[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
    };
    let older: Vec<_> = reasons("older_incomplete_reasons").collect();
    if !older.is_empty() {
        let what = if report["symbols_compared"] == true {
            "edges"
        } else {
            "symbols and edges"
        };
        for reason in &older {
            let _ = write!(text, "\n{what} not compared: {reason}");
        }
        let passes = older
            .iter()
            .any(|reason| reason.contains("extractor set") || reason.contains("imported after"));
        text.push_str(if passes {
            "\nnext: run `rhumbly index` after your next change, then `rhumbly diff` again"
        } else {
            "\nnext: for callers of a change, use `rhumbly impact --base <commit>`"
        });
    }
    if report["truncated"] == true {
        text.push_str("\ntruncated");
        let cuts: Vec<_> = reasons("truncated_reasons").collect();
        if !cuts.is_empty() {
            let _ = write!(text, ": {}", cuts.join("; "));
        }
    }
}
