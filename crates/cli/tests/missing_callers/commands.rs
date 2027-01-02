//! `callees`, `path`, `query` and `architecture` agree with `callers`.

use super::support::{indexed, json, output};
use tempfile::TempDir;

fn workspace() -> TempDir {
    indexed(&[
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nfoo_store = \"1\"\n",
        ),
        ("src/lib.rs", "pub mod math;\npub mod x;\npub mod run;\n"),
        ("src/math.rs", "pub fn double() {}\n"),
        ("src/x.rs", "pub fn save() {}\n"),
        (
            "src/run.rs",
            "use crate::math::double as dbl;\npub fn rust_renamed() { dbl(); }\npub fn outside() { foo_store::x::save(); }\n",
        ),
        ("web/math.ts", "export function add() {}\n"),
        (
            "web/use.ts",
            "import { add as plus } from './math';\nexport function ts_renamed() { plus(); }\n",
        ),
        ("py/tools.py", "def helper():\n    pass\n"),
        (
            "py/use.py",
            "from tools import helper as h\n\ndef py_renamed():\n    h()\n",
        ),
        ("web/card.tsx", "export function Card() { return <b />; }\n"),
        (
            "web/page.tsx",
            "import { Card } from './card';\nexport function page() { return <Card />; }\n",
        ),
    ])
}

const RENAMED: [(&str, &str, &str); 4] = [
    ("rust_renamed", "double", "src/math.rs"),
    ("ts_renamed", "add", "web/math.ts"),
    ("py_renamed", "helper", "py/tools.py"),
    ("page", "Card", "web/card.tsx"),
];

#[test]
fn callees_and_path_follow_renames_and_elements() {
    let repo = workspace();
    for (caller, target, path) in RENAMED {
        let callees = json(repo.path(), &["callees", caller]);
        let targets = callees["results"][0]["targets"]
            .as_array()
            .expect("targets");
        assert_eq!(targets.len(), 1, "{callees}");
        assert_eq!(targets[0]["definition"]["path"], path, "{callees}");
        assert_eq!(targets[0]["certainty"], "inferred", "{callees}");
        let found = json(repo.path(), &["path", caller, target]);
        assert_eq!(
            found["results"].as_array().expect("paths").len(),
            1,
            "{found}"
        );
    }
    let outside = json(repo.path(), &["callees", "outside"]);
    let targets = outside["results"][0]["targets"]
        .as_array()
        .expect("targets");
    assert!(targets.is_empty(), "{outside}");
}

#[test]
fn the_graph_query_agrees_with_callers() {
    let repo = workspace();
    let edges = |target: &str| {
        let query = format!(
            "MATCH (caller:symbol)-[r:calls]->(target:symbol) WHERE target.name = '{target}' RETURN caller.name, r.certainty"
        );
        output(repo.path(), &["query", "--cypher", &query])
    };
    for (caller, target, _) in RENAMED {
        let found = edges(target);
        assert!(
            found.contains(caller) && found.contains("inferred"),
            "{found}"
        );
    }
    let saved = edges("save");
    assert!(!saved.contains("outside"), "{saved}");
}

#[test]
fn architecture_agrees_with_callers() {
    let repo = indexed(&[
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nfoo_store = \"1\"\n",
        ),
        ("src/math/mod.rs", "pub fn double() {}\n"),
        ("src/x/mod.rs", "pub fn save() {}\n"),
        (
            "src/run/mod.rs",
            "use crate::math::double as dbl;\npub fn renamed() { dbl(); }\npub fn outside() { foo_store::x::save(); }\n",
        ),
    ]);
    let report = json(repo.path(), &["architecture"]);
    let text = report["edges"].to_string();
    assert!(text.contains("src/math"), "{report}");
    assert!(!text.contains("src/x"), "{report}");
}
