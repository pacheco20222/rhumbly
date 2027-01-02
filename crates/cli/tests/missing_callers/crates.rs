//! A Rust crate name in a path is evidence only when a Cargo manifest declares it (FR-03).

use super::support::{indexed, json, link, links, notices};
use std::collections::BTreeSet;

const STORE: &str = "crates/store/src/x.rs";

fn package(name: &str, extra: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{extra}")
}

fn workspace(app_dependencies: &str, app: &str) -> tempfile::TempDir {
    let store = package("my_store", "");
    let caller = package("app", &format!("[dependencies]\n{app_dependencies}"));
    indexed(&[
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        ("crates/store/Cargo.toml", &store),
        ("crates/store/src/lib.rs", "pub mod x;\n"),
        (
            STORE,
            "pub fn save() {}\npub struct Db;\nimpl Db { pub fn save() {} }\n",
        ),
        ("crates/app/Cargo.toml", &caller),
        ("crates/app/src/lib.rs", app),
    ])
}

#[test]
fn a_folder_name_suffix_of_an_external_crate_links_nothing() {
    let repo = workspace(
        "foo_store = \"1\"\n",
        "use foo_store::x;\nuse foo_store::x::save as keep;\npub fn path() { foo_store::x::save(); }\npub fn member() { foo_store::x::Db::save(); }\npub fn used() { x::save(); }\npub fn renamed() { keep(); }\n",
    );
    let report = json(repo.path(), &["callers", "save"]);
    assert_eq!(links(&report), BTreeSet::new(), "{report}");
    assert!(!notices(&report).contains("not linked"), "{report}");
}

#[test]
fn declared_names_and_renames_are_evidence() {
    let repo = workspace(
        "my_store = { path = \"../store\" }\nkept = { package = \"my_store\", path = \"../store\" }\n",
        "use my_store::x;\nuse kept::x::save as keep;\npub fn path() { my_store::x::save(); }\npub fn alias() { kept::x::save(); }\npub fn used() { x::save(); }\npub fn renamed() { keep(); }\npub fn folder() { store::x::save(); }\n",
    );
    let found = links(&json(repo.path(), &["callers", "save"]));
    let expected = BTreeSet::from([
        link("path", STORE, "inferred"),
        link("alias", STORE, "inferred"),
        link("used", STORE, "inferred"),
        link("renamed", STORE, "inferred"),
        // No manifest calls the crate `store`.
        link("folder", STORE, "candidate"),
    ]);
    assert_eq!(found, expected);
}

#[test]
fn a_missing_manifest_or_a_tie_stays_a_candidate() {
    let library = package("twin", "");
    let repo = indexed(&[
        ("a/Cargo.toml", &library),
        ("a/src/x.rs", "pub fn save() {}\n"),
        ("b/Cargo.toml", &library),
        ("b/src/x.rs", "pub fn save() {}\n"),
        ("bare/src/x.rs", "pub fn load() {}\n"),
        (
            "c/src/lib.rs",
            "pub fn tied() { twin::x::save(); }\npub fn unknown() { bare::x::load(); }\n",
        ),
    ]);
    let tied = links(&json(repo.path(), &["callers", "save"]));
    let expected = BTreeSet::from([
        link("tied", "a/src/x.rs", "candidate"),
        link("tied", "b/src/x.rs", "candidate"),
    ]);
    assert_eq!(tied, expected);
    let unknown = links(&json(repo.path(), &["callers", "load"]));
    assert_eq!(
        unknown,
        BTreeSet::from([link("unknown", "bare/src/x.rs", "candidate")])
    );
}
