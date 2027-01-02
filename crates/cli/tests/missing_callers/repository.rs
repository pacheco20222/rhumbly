//! Indexes a copy of this repository's crates and compares `callers` with `refs`.

use super::support::{json, output};
use std::{collections::BTreeSet, fs, path::Path};
use tempfile::tempdir;

/// Free functions that one file declares and other files reach through a module path.
const FUNCTIONS: &[(&str, &str)] = &[
    ("source_text", "names"),
    ("path_qualifier_allows", "narrowing"),
    ("range_of", "scan"),
    ("reference_select_columns", "rows"),
];

fn copy_sources(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create");
    for entry in fs::read_dir(from).expect("read") {
        let entry = entry.expect("entry");
        let (source, name) = (entry.path(), entry.file_name());
        if source.is_dir() {
            if name != "target" && name != "fixtures" {
                copy_sources(&source, &to.join(name));
            }
        } else if source
            .extension()
            .is_some_and(|extension| extension == "rs")
        {
            fs::copy(&source, to.join(name)).expect("copy");
        }
    }
}

#[test]
fn callers_finds_the_module_qualified_calls_that_refs_finds() {
    let repo = tempdir().expect("tempdir");
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    copy_sources(&crates, &repo.path().join("crates"));
    output(repo.path(), &["index"]);
    for (name, module) in FUNCTIONS {
        let refs = json(repo.path(), &["refs", name]);
        let qualified: BTreeSet<_> = refs["results"]
            .as_array()
            .expect("sites")
            .iter()
            .filter(|site| {
                site["qualifier"]
                    .as_str()
                    .is_some_and(|qualifier| qualifier.rsplit('.').next() == Some(*module))
            })
            .map(|site| (site["path"].to_string(), site["line"].to_string()))
            .collect();
        let callers = json(repo.path(), &["callers", name]);
        assert_eq!(callers["truncation"]["truncated"], false, "{name}");
        let linked: BTreeSet<_> = callers["results"]
            .as_array()
            .expect("groups")
            .iter()
            .flat_map(|group| group["links"].as_array().expect("links"))
            .map(|link| {
                (
                    link["site"]["path"].to_string(),
                    link["site"]["line"].to_string(),
                )
            })
            .collect();
        let missing: Vec<_> = qualified.difference(&linked).collect();
        assert!(missing.is_empty(), "{name}: {missing:?}");
        if *name == "source_text" {
            assert!(qualified.len() > 40, "{}", qualified.len());
        }
    }
}
