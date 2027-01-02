//! Module paths are resolved from the calling module, and only an equal module is `inferred`.
//! Every fixture is also read through the graph, which must show the same links (FR-03).

use super::support::{indexed, json};
use std::{collections::BTreeSet, path::Path};
use tempfile::TempDir;

/// Caller, target path and certainty.
type Edge = (String, String, String);

fn text(value: &serde_json::Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn searched(repo: &Path, name: &str) -> BTreeSet<Edge> {
    let report = json(repo, &["callers", name]);
    let mut found = BTreeSet::new();
    for group in report["results"].as_array().expect("results") {
        for link in group["links"].as_array().expect("links") {
            let caller = text(&group["caller"]["name"]);
            let path = text(&link["target"]["path"]);
            found.insert((caller, path, text(&link["certainty"])));
        }
    }
    found
}

fn graphed(repo: &Path, name: &str) -> BTreeSet<Edge> {
    let query = format!(
        "MATCH (caller:symbol)-[r:calls]->(target:symbol) WHERE target.name = '{name}' RETURN caller.name, target.path, r.certainty"
    );
    let report = json(repo, &["query", "--cypher", &query]);
    report["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| {
            let cell = |column: &str| text(&row[column]);
            (
                cell("caller.name"),
                cell("target.path"),
                cell("r.certainty"),
            )
        })
        .collect()
}

/// `callers` and the graph both show exactly these links.
fn assert_links(repo: &TempDir, name: &str, expected: &[(&str, &str, &str)]) {
    let expected: BTreeSet<Edge> = expected
        .iter()
        .map(|(caller, path, certainty)| {
            let owned = |text: &str| text.to_owned();
            (owned(caller), owned(path), owned(certainty))
        })
        .collect();
    assert_eq!(searched(repo.path(), name), expected, "callers {name}");
    assert_eq!(graphed(repo.path(), name), expected, "graph {name}");
}

const MANIFEST: (&str, &str) = (
    "Cargo.toml",
    "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
);
const GO: &str = "pub fn go() {}\n";

#[test]
fn super_self_and_crate_start_where_they_are_written() {
    let repo = indexed(&[
        MANIFEST,
        ("src/lib.rs", "pub mod util;\npub mod a;\npub mod b;\n"),
        ("src/util.rs", GO),
        (
            "src/a/mod.rs",
            "pub mod util;\npub mod x;\npub fn from_mod() { self::util::go(); }\n",
        ),
        ("src/a/util.rs", GO),
        ("src/b/mod.rs", "pub mod util;\n"),
        ("src/b/util.rs", GO),
        (
            "src/a/x.rs",
            "pub fn one() { super::util::go(); }\npub fn two() { super::super::util::go(); }\npub fn three() { crate::b::util::go(); }\n",
        ),
    ]);
    assert_links(
        &repo,
        "go",
        &[
            ("from_mod", "src/a/util.rs", "inferred"),
            ("one", "src/a/util.rs", "inferred"),
            ("two", "src/util.rs", "inferred"),
            ("three", "src/b/util.rs", "inferred"),
        ],
    );
}

#[test]
fn each_target_is_its_own_crate() {
    let program =
        "mod helper { pub fn run() {} }\npub fn main() { helper::run(); crate::helper::run(); }\n";
    let repo = indexed(&[
        MANIFEST,
        ("src/bin/tool.rs", program),
        ("src/bin/other.rs", program),
        (
            "tests/one.rs",
            "mod common;\nfn one() { common::setup(); }\n",
        ),
        (
            "tests/two/main.rs",
            "mod common;\nfn two() { crate::common::setup(); }\n",
        ),
        ("tests/common.rs", "pub fn setup() {}\n"),
        ("tests/two/common.rs", "pub fn setup() {}\n"),
    ]);
    assert_links(
        &repo,
        "run",
        &[
            ("main", "src/bin/tool.rs", "inferred"),
            ("main", "src/bin/other.rs", "inferred"),
        ],
    );
    let report = json(repo.path(), &["callers", "run"]);
    for group in report["results"].as_array().expect("results") {
        for link in group["links"].as_array().expect("links") {
            assert_eq!(link["site"]["path"], link["target"]["path"], "{report}");
        }
    }
    assert_links(
        &repo,
        "setup",
        &[
            ("one", "tests/common.rs", "inferred"),
            ("two", "tests/two/common.rs", "inferred"),
        ],
    );
}

#[test]
fn inline_modules_reexports_and_shadowing() {
    let repo = indexed(&[
        MANIFEST,
        (
            "src/lib.rs",
            "pub mod store;\npub mod facade;\npub mod run;\npub mod shadow;\n",
        ),
        ("src/store.rs", "pub fn save() {}\n"),
        ("src/facade.rs", "pub use crate::store::save;\n"),
        (
            "src/run.rs",
            "use crate::facade;\nuse crate::store::save;\nmod inner {\n    pub fn save() {}\n    pub mod deeper { pub fn up() { super::save(); } }\n    pub fn own() { self::save(); }\n}\npub fn nested() { inner::save(); }\npub fn reexported() { facade::save(); }\npub fn plain() { save(); }\n",
        ),
        (
            "src/shadow.rs",
            "use crate::store::save;\npub fn shadowed() { fn save() {} save(); }\n",
        ),
    ]);
    let found = searched(repo.path(), "save");
    let edge =
        |caller: &str, path: &str| (caller.to_owned(), path.to_owned(), "inferred".to_owned());
    let expected = BTreeSet::from([
        edge("up", "src/run.rs"),
        edge("own", "src/run.rs"),
        edge("nested", "src/run.rs"),
        edge("shadowed", "src/shadow.rs"),
        edge("reexported", "src/store.rs"),
        edge("plain", "src/store.rs"),
    ]);
    assert_eq!(found, expected);
    assert_eq!(graphed(repo.path(), "save"), expected);
}

#[test]
fn a_use_path_names_the_function_across_crates() {
    let library = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
    let (left, right) = (library("left"), library("right"));
    let app = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nleft = { path = \"../left\" }\nright = { path = \"../right\" }\n";
    let repo = indexed(&[
        ("left/Cargo.toml", &left),
        ("left/src/lib.rs", "pub mod io;\npub use io::read;\n"),
        ("left/src/io.rs", "pub fn read() {}\n"),
        ("right/Cargo.toml", &right),
        ("right/src/lib.rs", "pub mod io;\n"),
        ("right/src/io.rs", "pub fn read() {}\n"),
        ("app/Cargo.toml", app),
        ("app/src/lib.rs", "mod a;\nmod b;\nmod c;\nmod d;\n"),
        (
            "app/src/a.rs",
            "use left::io::read;\npub fn direct() { read(); }\n",
        ),
        (
            "app/src/b.rs",
            "use right::io;\npub fn module() { io::read(); }\n",
        ),
        (
            "app/src/c.rs",
            "use left::read;\npub fn through() { read(); }\n",
        ),
        (
            "app/src/d.rs",
            "use left::io::*;\npub fn globbed() { read(); }\n",
        ),
    ]);
    assert_links(
        &repo,
        "read",
        &[
            ("direct", "left/src/io.rs", "inferred"),
            ("module", "right/src/io.rs", "inferred"),
            ("through", "left/src/io.rs", "inferred"),
            ("globbed", "left/src/io.rs", "candidate"),
            ("globbed", "right/src/io.rs", "candidate"),
        ],
    );
}

#[test]
fn cfg_variants_and_path_modules_are_not_proven() {
    let repo = indexed(&[
        MANIFEST,
        (
            "src/lib.rs",
            "pub mod os;\npub mod run;\n#[path = \"elsewhere.rs\"]\npub mod moved;\n",
        ),
        (
            "src/os.rs",
            "#[cfg(unix)]\npub fn wait() {}\n#[cfg(windows)]\npub fn wait() {}\n",
        ),
        ("src/elsewhere.rs", "pub fn hidden() {}\n"),
        (
            "src/run.rs",
            "pub fn waits() { crate::os::wait(); }\npub fn hides() { crate::moved::hidden(); }\n",
        ),
    ]);
    assert_links(&repo, "wait", &[("waits", "src/os.rs", "candidate")]);
    assert_links(
        &repo,
        "hidden",
        &[("hides", "src/elsewhere.rs", "candidate")],
    );
}

#[test]
fn an_inline_body_is_the_module_even_beside_a_file_of_its_name() {
    let repo = indexed(&[
        MANIFEST,
        (
            "src/lib.rs",
            "mod imp { pub fn go() {} }\npub fn one() { imp::go(); }\n",
        ),
        ("src/imp.rs", GO),
        (
            "tests/all.rs",
            "mod common { pub fn go() {} }\nfn two() { common::go(); }\n",
        ),
        ("tests/common/mod.rs", GO),
    ]);
    assert_links(
        &repo,
        "go",
        &[
            ("one", "src/lib.rs", "inferred"),
            ("two", "tests/all.rs", "inferred"),
        ],
    );
}

#[test]
fn a_use_that_can_hide_a_child_module_leaves_the_call_unproven() {
    let repo = indexed(&[
        MANIFEST,
        ("src/lib.rs", "pub mod a;\npub mod run;\npub mod same;\n"),
        ("src/a.rs", GO),
        (
            "src/run.rs",
            "mod util;\npub fn hidden() { use crate::a as util; util::go(); }\n",
        ),
        ("src/run/util.rs", GO),
        (
            "src/same.rs",
            "mod parse;\nuse parse::parse;\npub fn kept() { parse(); parse::go(); }\n",
        ),
        ("src/same/parse.rs", "pub fn parse() {}\npub fn go() {}\n"),
    ]);
    for edge in searched(repo.path(), "go").union(&graphed(repo.path(), "go")) {
        let proven = edge.2 == "inferred";
        assert_eq!(proven, edge.0 == "kept", "{edge:?}");
        assert!(!proven || edge.1 == "src/same/parse.rs", "{edge:?}");
    }
    assert!(
        searched(repo.path(), "go")
            .iter()
            .any(|edge| edge.0 == "kept")
    );
    assert!(
        searched(repo.path(), "go")
            .iter()
            .any(|edge| edge.0 == "hidden")
    );
}
