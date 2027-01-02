use assert_cmd::Command;
use serde_json::Value;
use std::{collections::BTreeSet, fs, path::Path};
use tempfile::{TempDir, tempdir};

pub fn indexed(files: &[(&str, &str)]) -> TempDir {
    let repo = tempdir().expect("tempdir");
    for (path, content) in files {
        let full = repo.path().join(path);
        fs::create_dir_all(full.parent().expect("parent")).expect("mkdir");
        fs::write(full, content).expect("write");
    }
    output(repo.path(), &["index"]);
    repo
}

pub fn output(repo: &Path, args: &[&str]) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rhumbly"));
    command.args(args).arg("--repo").arg(repo);
    let bytes = command.assert().success().get_output().stdout.clone();
    String::from_utf8(bytes).expect("utf-8")
}

pub fn json(repo: &Path, args: &[&str]) -> Value {
    let mut all = args.to_vec();
    all.extend(["--format", "json"]);
    if !matches!(args[0], "architecture" | "path") {
        all.extend(["--budget", "1048576", "--limit", "1000"]);
    }
    if matches!(args[0], "callers" | "callees") {
        all.push("--all-candidates");
    }
    serde_json::from_str(&output(repo, &all)).expect("json")
}

/// One incoming link: the caller's name and the target's path, certainty and qualified name.
#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Link {
    pub caller: String,
    pub target: String,
    pub certainty: String,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

pub fn links(report: &Value) -> BTreeSet<Link> {
    let mut found = BTreeSet::new();
    for group in report["results"].as_array().expect("results") {
        let caller = text(&group["caller"]["qualified_name"]);
        for link in group["links"].as_array().expect("links") {
            found.insert(Link {
                caller: caller.clone(),
                target: text(&link["target"]["path"]),
                certainty: text(&link["certainty"]),
            });
        }
    }
    found
}

pub fn link(caller: &str, target: &str, certainty: &str) -> Link {
    Link {
        caller: caller.to_owned(),
        target: target.to_owned(),
        certainty: certainty.to_owned(),
    }
}

pub fn notices(report: &Value) -> String {
    report["notices"].to_string()
}
