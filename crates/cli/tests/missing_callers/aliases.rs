use super::support::{indexed, json, link, links};
use std::collections::BTreeSet;

fn ref_names(report: &serde_json::Value) -> Vec<(String, u64)> {
    report["results"]
        .as_array()
        .expect("results")
        .iter()
        .map(|site| {
            let name = site["name"].as_str().expect("name").to_owned();
            (name, site["line"].as_u64().expect("line"))
        })
        .collect()
}

#[test]
fn a_typescript_import_alias_keeps_the_callers_of_the_original() {
    let repo = indexed(&[
        ("math.ts", "export function add() {}\n"),
        (
            "use.ts",
            "import { add as plus } from './math';\nexport function sum() { plus(); }\nexport function local() { const plus = () => 0; plus(); }\n",
        ),
        (
            "other.ts",
            "import { add as extra } from 'some-library';\nexport function outside() { extra(); }\n",
        ),
    ]);
    let found = links(&json(repo.path(), &["callers", "add"]));
    assert_eq!(found, BTreeSet::from([link("sum", "math.ts", "inferred")]));
    let refs = ref_names(&json(repo.path(), &["refs", "add"]));
    // `plus()` is proven to call `add`, so a definition called `plus` does not get it.
    let repo = indexed(&[
        ("math.ts", "export function add() {}\n"),
        ("plus.ts", "export function plus() {}\n"),
        (
            "use.ts",
            "import { add as plus } from './math';\nexport function sum() { plus(); }\n",
        ),
    ]);
    assert_eq!(
        links(&json(repo.path(), &["callers", "plus"])),
        BTreeSet::new()
    );
    assert!(refs.contains(&("plus".to_owned(), 2)), "{refs:?}");
    assert!(!refs.contains(&("plus".to_owned(), 3)), "{refs:?}");
}

#[test]
fn a_python_import_alias_keeps_the_callers_of_the_original() {
    let repo = indexed(&[
        ("tools.py", "def helper():\n    pass\n"),
        (
            "use.py",
            "from tools import helper as h\n\ndef run():\n    h()\n\ndef shadow(h):\n    h()\n",
        ),
    ]);
    let found = links(&json(repo.path(), &["callers", "helper"]));
    assert_eq!(found, BTreeSet::from([link("run", "tools.py", "inferred")]));
    let refs = ref_names(&json(repo.path(), &["refs", "helper"]));
    assert!(refs.contains(&("h".to_owned(), 4)), "{refs:?}");
    assert!(!refs.contains(&("h".to_owned(), 7)), "{refs:?}");
}

#[test]
fn a_rust_use_alias_keeps_the_callers_of_the_original() {
    let repo = indexed(&[
        ("src/lib.rs", "pub mod a;\npub mod b;\n"),
        ("src/a.rs", "pub fn double() {}\n"),
        (
            "src/b.rs",
            "use crate::a::double as dbl;\nuse std::mem::take as grab;\npub fn twice() { dbl(); }\npub fn shadow() { let dbl = || (); dbl(); }\npub fn outside() { grab(); }\npub mod grouped {\n    use crate::a::{double as two};\n    pub fn inner() { two(); }\n}\n",
        ),
        ("src/c.rs", "pub fn take() {}\n"),
    ]);
    let found = links(&json(repo.path(), &["callers", "double"]));
    let expected = BTreeSet::from([
        link("twice", "src/a.rs", "inferred"),
        link("grouped.inner", "src/a.rs", "inferred"),
    ]);
    assert_eq!(found, expected);
    let refs = ref_names(&json(repo.path(), &["refs", "double"]));
    assert!(refs.contains(&("dbl".to_owned(), 3)), "{refs:?}");
    assert!(!refs.contains(&("dbl".to_owned(), 4)), "{refs:?}");
    assert_eq!(
        links(&json(repo.path(), &["callers", "take"])),
        BTreeSet::new()
    );
}
