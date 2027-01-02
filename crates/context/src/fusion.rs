//! Weighted reciprocal rank fusion, penalties and overlap merging over resolved units.
//!
//! A unit's fused score is the sum over the ranked lists that selected it of
//! `weight / (RRF_K + rank)`. List weights live on the evidence: a generic name halves its
//! lists, a relationship list is weighted by `1 / ambiguity` of the linked name, and a weak
//! natural-language lexical term counts half. The fused sum is clamped below 1.0, multiplied
//! by any path penalties, and only then does an exact identity add its boost, so a
//! qualified term that names a definition always ranks first. Floats are summed in list order
//! and rounded to six decimals, so equal inputs always give equal output.

use crate::{Channel, Evidence, UnitKind, units::Unit, views};
use std::path::Path;

mod documents;
mod overlap;

/// Reciprocal rank fusion constant.
pub(crate) const RRF_K: f64 = 60.0;
/// Largest fused score before boosts, so the identity boost always dominates.
const MAX_FUSED: f64 = 0.999_999;
/// Added when a qualified task term names the unit's definition.
pub(crate) const IDENTITY_BOOST: f64 = 1.0;
/// Added when an exact-case plain identifier names few definitions and none is generic.
pub(crate) const EXACT_NAME_BOOST: f64 = 0.05;
/// Multiplier for test files unless the task mentions tests.
pub(crate) const TEST_PENALTY: f64 = 0.8;
/// Multiplier for config and documentation hits backed only by path matches.
const NON_CODE_PATH_PENALTY: f64 = 0.25;
/// Multiplier for prose and agent instructions, small enough to rank them below source.
const DOCUMENT_PENALTY: f64 = 0.05;

/// A unit with its final score.
pub(crate) struct Scored {
    pub(crate) unit: Unit,
    pub(crate) score: f64,
}

/// What one list adds to a unit's score.
pub(crate) fn contribution(entry: &Evidence) -> f64 {
    entry.weight / (RRF_K + entry.rank as f64)
}

/// Merges overlapping units, scores them and orders them by score, then path, then start.
pub(crate) fn rank(units: Vec<Unit>, task: &str) -> Vec<Scored> {
    let mentions_test = task_mentions_test(task);
    let mentions_documents = documents::task_mentions_documents(task);
    let mut scored: Vec<Scored> = overlap::merge(units, mentions_test)
        .into_iter()
        .map(|unit| {
            let mut score = score(&unit, mentions_test);
            let path = unit.path.as_str();
            if !mentions_documents && documents::is_word_matched_document(path, &unit.evidence) {
                score = (score * DOCUMENT_PENALTY * 1e6).round() / 1e6;
            }
            Scored { score, unit }
        })
        .collect();
    scored.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.unit.path.cmp(&b.unit.path))
            .then_with(|| a.unit.shape.emit.start().cmp(&b.unit.shape.emit.start()))
    });
    scored
}

/// The fused score of a unit.
pub(crate) fn score(unit: &Unit, task_mentions_test: bool) -> f64 {
    let fused: f64 = unit.evidence.iter().map(contribution).sum();
    let mut value = fused.min(MAX_FUSED);
    if is_test_path(unit.path.as_str()) && !task_mentions_test {
        value *= TEST_PENALTY;
    }
    if unit
        .evidence
        .iter()
        .all(|entry| entry.channel == Channel::Path)
        && is_config_or_doc(unit.path.as_str())
    {
        value *= NON_CODE_PATH_PENALTY;
    }
    if unit.evidence.iter().any(|entry| entry.identity) {
        value += IDENTITY_BOOST;
    } else if unit.evidence.iter().any(|entry| entry.exact_name) {
        value += EXACT_NAME_BOOST;
    }
    (value * 1e6).round() / 1e6
}

fn is_config_or_doc(path: &str) -> bool {
    let filename = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    filename == "dockerfile"
        || filename.starts_with("dockerfile.")
        || filename.ends_with(".dockerfile")
        || matches!(
            Path::new(&filename)
                .extension()
                .and_then(|ext| ext.to_str()),
            Some(
                "cfg"
                    | "conf"
                    | "ini"
                    | "json"
                    | "md"
                    | "markdown"
                    | "toml"
                    | "xml"
                    | "yaml"
                    | "yml"
            )
        )
}

/// Whether the task names tests as a whole word (`test` or `tests`).
pub(crate) fn task_mentions_test(task: &str) -> bool {
    task.split(|c: char| !c.is_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case("test") || word.eq_ignore_ascii_case("tests"))
}

/// Whether a path is a test file by whole path segment or file-name word: a `test` or `tests`
/// directory, a stem of `test`/`tests` or starting `test_` or `tests_`, ending `_test`, `_tests`, `Test`
/// or `Tests`, or a `.test.` or `.tests.` name part. Substrings such as `latest` do not match.
pub(crate) fn is_test_path(path: &str) -> bool {
    let mut directories: Vec<&str> = path.split('/').collect();
    let file = directories.pop().unwrap_or_default();
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let first_part = stem.split('.').next().unwrap_or(stem);
    directories
        .iter()
        .any(|part| matches!(*part, "tests" | "test"))
        || stem
            .split('.')
            .skip(1)
            .any(|part| matches!(part, "test" | "tests"))
        || matches!(first_part, "test" | "tests")
        || first_part.starts_with("test_")
        || first_part.starts_with("tests_")
        || ["_test", "_tests", "Test", "Tests"]
            .iter()
            .any(|suffix| first_part.ends_with(suffix))
}

/// Whether a unit carries a grounded definition selected by symbol or lexical search.
pub(crate) fn carries_symbol(unit: &Unit) -> bool {
    unit.shape.kind == UnitKind::Definition
        && unit
            .evidence
            .iter()
            .any(|entry| matches!(entry.channel, Channel::Symbol | Channel::Lexical))
}

/// Largest union of two partially overlapping windows.
pub(crate) const MAX_UNION_BYTES: usize = views::WINDOW_MAX;

#[cfg(test)]
mod tests;
