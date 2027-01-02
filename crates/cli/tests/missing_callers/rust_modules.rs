use super::support::{indexed, json, link, links};
use std::collections::BTreeSet;
use tempfile::TempDir;

const NAMES: &str = "crates/util/src/names.rs";
const OTHER: &str = "crates/util/src/other.rs";
const PARSER: &str = "crates/util/src/parser.rs";

fn workspace() -> TempDir {
    indexed(&[
        (
            "crates/util/Cargo.toml",
            "[package]\nname = \"rhumbly-util\"\nversion = \"0.1.0\"\n[lib]\nname = \"util_util\"\n",
        ),
        (
            "crates/app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nrhumbly-util = { path = \"../util\" }\nutil = { package = \"rhumbly-util\", path = \"../util\" }\n",
        ),
        (
            "crates/util/src/lib.rs",
            // A glob re-export, which no resolution follows.
            "pub mod names;\npub mod other;\npub mod parser;\npub use names::*;\n",
        ),
        (
            NAMES,
            "pub fn source_text() {}\npub struct Parser;\nimpl Parser { pub fn new() -> Self { Parser } }\n",
        ),
        (OTHER, "pub fn source_text() {}\n"),
        (PARSER, "pub fn new() {}\n"),
        (
            "crates/app/src/lib.rs",
            r"use util::names;
pub fn relative() { names::source_text(); }
pub fn absolute() { util_util::names::source_text(); }
pub fn sibling() { util::other::source_text(); }
pub fn reexported() { util::source_text(); }
pub fn external() { std::source_text(); }
pub fn typed() { util::Parser::new(); }
pub fn module() { util::parser::new(); }
pub fn std_type() { Vec::new(); }
mod inner { pub fn nested() {} }
pub fn inline() { inner::nested(); }
",
        ),
    ])
}

#[test]
fn module_paths_link_free_functions_with_the_certainty_the_path_proves() {
    let repo = workspace();
    let found = links(&json(repo.path(), &["callers", "source_text"]));
    let expected = BTreeSet::from([
        link("relative", NAMES, "inferred"),
        link("absolute", NAMES, "inferred"),
        link("sibling", OTHER, "inferred"),
        // The path names no module of either definition.
        link("reexported", NAMES, "candidate"),
        link("reexported", OTHER, "candidate"),
    ]);
    assert_eq!(found, expected);
}

#[test]
fn a_type_and_a_module_of_one_name_never_share_calls() {
    let repo = workspace();
    let method = links(&json(repo.path(), &["callers", "Parser.new"]));
    assert_eq!(method, BTreeSet::from([link("typed", NAMES, "candidate")]));
    let bare = links(&json(repo.path(), &["callers", "new"]));
    let expected = BTreeSet::from([
        link("typed", NAMES, "candidate"),
        link("module", PARSER, "inferred"),
    ]);
    assert_eq!(bare, expected);
}

#[test]
fn an_inline_module_path_is_module_evidence() {
    let repo = workspace();
    let found = links(&json(repo.path(), &["callers", "nested"]));
    let expected = BTreeSet::from([link("inline", "crates/app/src/lib.rs", "inferred")]);
    assert_eq!(found, expected);
}

#[test]
fn callees_agree_with_callers() {
    let repo = workspace();
    let report = json(repo.path(), &["callees", "relative"]);
    let targets = report["results"][0]["targets"].as_array().expect("targets");
    assert_eq!(targets.len(), 1, "{report}");
    assert_eq!(targets[0]["definition"]["path"], NAMES);
    assert_eq!(targets[0]["certainty"], "inferred");
}
