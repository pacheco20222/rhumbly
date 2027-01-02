//! A `use` inside a function applies to that function only, and can hide a child module there.
//! A link that the `use` leaves open is never `inferred` (FR-03).

use super::{
    resolution::{GO, MANIFEST, assert_links, searched},
    support::indexed,
};

/// A name, the files beside `src/run.rs`, and the `use` under test.
type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a str);

/// `src/run.rs` has its own `mod util`; every caller there writes `util::go()`.
fn run_beside(files: &[(&str, &str)], run: &str) -> tempfile::TempDir {
    let mut all = vec![MANIFEST, ("src/run/util.rs", GO), ("src/run.rs", run)];
    all.extend_from_slice(files);
    indexed(&all)
}

#[test]
fn a_use_that_brings_another_module_leaves_only_its_function_unproven() {
    let cases: [Case<'_>; 4] = [
        (
            "renamed",
            &[
                ("src/lib.rs", "pub mod a;\npub mod run;\n"),
                ("src/a.rs", GO),
            ],
            "use crate::a as util;",
        ),
        (
            "a module and a function of one name",
            &[
                ("src/lib.rs", "pub mod both;\npub mod run;\n"),
                (
                    "src/both.rs",
                    "pub fn util() {}\npub mod util { pub fn go() {} }\n",
                ),
            ],
            "use crate::both::util;",
        ),
        (
            "glob",
            &[
                ("src/lib.rs", "pub mod inner;\npub mod run;\n"),
                ("src/inner.rs", "pub mod util { pub fn go() {} }\n"),
            ],
            "use crate::inner::*;",
        ),
        (
            "glob that passes a module on",
            &[
                ("src/lib.rs", "pub mod a;\npub mod inner;\npub mod run;\n"),
                ("src/a.rs", GO),
                ("src/inner.rs", "pub use crate::a as util;\n"),
            ],
            "use crate::inner::*;",
        ),
    ];
    for (case, files, declaration) in cases {
        let run = format!(
            "mod util;\npub fn hidden() {{ {declaration} util::go(); }}\npub fn kept() {{ util::go(); }}\n"
        );
        let edges = searched(run_beside(files, &run).path(), "go");
        let proven: Vec<_> = edges.iter().filter(|edge| edge.2 == "inferred").collect();
        assert_eq!(proven.len(), 1, "{case}: {edges:?}");
        assert_eq!(
            (proven[0].0.as_str(), proven[0].1.as_str()),
            ("kept", "src/run/util.rs"),
            "{case}"
        );
        assert!(edges.iter().any(|edge| edge.0 == "hidden"), "{case}");
    }
}

#[test]
fn a_use_that_brings_no_module_keeps_the_child() {
    let run = "mod util;
use util::util;
enum Kind { One }
pub fn function() { use util::util; util(); util::go(); }
pub fn variants() { use Kind::*; let _ = One; util::go(); }
pub fn unrelated() { use crate::inner::*; other(); util::go(); }
";
    let repo = indexed(&[
        MANIFEST,
        ("src/lib.rs", "pub mod inner;\npub mod run;\n"),
        ("src/inner.rs", "pub fn other() {}\n"),
        ("src/run.rs", run),
        ("src/run/util.rs", "pub fn util() {}\npub fn go() {}\n"),
    ]);
    let util = "src/run/util.rs";
    let links = ["function", "variants", "unrelated"].map(|caller| (caller, util, "inferred"));
    assert_links(&repo, "go", &links);
}

#[test]
fn a_use_in_one_function_does_not_bind_in_another() {
    let repo = indexed(&[
        MANIFEST,
        ("src/lib.rs", "pub mod a;\npub mod b;\npub mod run;\n"),
        ("src/a.rs", GO),
        ("src/b.rs", GO),
        (
            "src/run.rs",
            "pub fn one() { use crate::a as m; m::go(); }\npub fn two() { use crate::b as m; m::go(); }\n",
        ),
    ]);
    assert_links(
        &repo,
        "go",
        &[
            ("one", "src/a.rs", "inferred"),
            ("two", "src/b.rs", "inferred"),
        ],
    );
}
