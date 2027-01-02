#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use assert_cmd::Command;
use serde_json::{Value, json};
use std::{fs, path::Path};
use tempfile::{TempDir, tempdir_in};

fn secure_dir() -> TempDir {
    let parent = std::env::var_os("RHUMBLY_TEST_SECURE_TOOL_DIR")
        .or_else(|| std::env::var_os("HOME"))
        .or_else(|| std::env::var_os("USERPROFILE"))
        .expect("set RHUMBLY_TEST_SECURE_TOOL_DIR, HOME or USERPROFILE to a trusted directory");
    tempdir_in(parent).expect("create trusted status fixture")
}

fn rhumbly(repo: &Path, args: &[&str]) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_rhumbly"))
        .arg("--repo")
        .arg(repo)
        .args(args)
        .assert()
        .success();
    String::from_utf8(result.get_output().stdout.clone()).expect("UTF-8 stdout")
}

fn write(repo: &Path, name: &str, contents: &str) {
    let path = repo.join(name);
    fs::create_dir_all(path.parent().expect("fixture parent")).expect("create directories");
    fs::write(path, contents).expect("write fixture");
}

fn status(repo: &Path, format: &str) -> String {
    rhumbly(repo, &["status", "--coverage", "--format", format])
}

fn parse(output: &str) -> Value {
    serde_json::from_str(output).expect("status JSON")
}

#[test]
fn coverage_reports_pinned_extractions_and_filtered_current_manifests() {
    let directory = secure_dir();
    let repo = directory.path();
    write(
        repo,
        "rust/lib.rs",
        "fn first() { second(); } fn second() {}",
    );
    write(
        repo,
        "dotnet/Program.cs",
        "class Program { void Main() { Run(); } void Run() {} }",
    );
    write(
        repo,
        "php/main.php",
        "<?php function first() { second(); } function second() {}",
    );
    write(
        repo,
        "go/service.go",
        "package service\nfunc run() { send() }\nfunc send() {}\n",
    );
    fs::File::create(repo.join("rust/oversized.rs"))
        .expect("create oversized source")
        .set_len(8 * 1024 * 1024 + 1)
        .expect("set oversized source length");
    write(repo, "rust/Cargo.toml", "");
    write(repo, "dotnet/App.csproj", "");
    write(repo, "php/composer.json", "{}");
    write(repo, ".gitignore", "git-ignored/\n");
    write(repo, ".rhumblyignore", "rhumbly-ignored/\n");
    write(repo, "git-ignored/package.json", "{}");
    write(repo, "rhumbly-ignored/go.mod", "");
    write(repo, ".env.local/package.json", "{}");
    let outside = secure_dir();
    add_symlink_manifest(repo, outside.path());

    rhumbly(repo, &["index"]);
    write(repo, "rust/added.rs", "fn added() {}");
    write(repo, "web/package.json", "{}");
    let database = repo.join(".rhumbly/index.sqlite");
    let original = fs::read(&database).expect("read index before status");
    let output = status(repo, "json");
    let report = parse(&output);
    assert_eq!(report["freshness"], "stale");
    let coverage = &report["coverage"];
    assert_eq!(
        coverage["manifests"],
        json!([
            "dotnet/App.csproj",
            "php/composer.json",
            "rust/Cargo.toml",
            "web/package.json"
        ])
    );
    assert_eq!(coverage["manifests_truncated"], false);
    assert_languages(coverage);
    assert_formats(repo, &output);
    assert_eq!(
        fs::read(database).expect("read index after status"),
        original
    );
}

#[test]
fn coverage_discovers_typescript_and_javascript_configuration_manifests() {
    let directory = secure_dir();
    let repo = directory.path();
    write(repo, "tsconfig.json", "{}");
    write(repo, "jsconfig.json", "{}");

    let report = parse(&status(repo, "json"));
    assert_eq!(
        report["coverage"]["manifests"],
        json!(["jsconfig.json", "tsconfig.json"])
    );
}

fn assert_languages(coverage: &Value) {
    let languages = coverage["languages"].as_array().expect("language rows");
    for (row, (language, extractor, symbols, extracted, skipped)) in languages.iter().zip([
        ("csharp", "rhumbly.treesitter.csharp/23", 3, 1, 0),
        ("go", "rhumbly.treesitter.go/4", 2, 1, 0),
        ("javascript", "rhumbly.treesitter.javascript/5", 0, 0, 0),
        ("php", "rhumbly.treesitter.php/20", 2, 1, 0),
        ("python", "rhumbly.treesitter.python/5", 0, 0, 0),
        ("rust", "rhumbly.treesitter.rust/14", 2, 1, 1),
        ("typescript", "rhumbly.treesitter.typescript/5", 0, 0, 0),
    ]) {
        assert_eq!(
            *row,
            json!({
                "language": language, "extractor": extractor, "indexed_files": extracted + skipped,
                "extracted_files": extracted, "partial_files": 0, "symbols": symbols,
                "references": extracted, "skipped_files": skipped, "unsupported_files": 0, "error_files": 0
            })
        );
    }
    assert_eq!(languages.len(), 8);
    assert_eq!(languages[7]["language"], "unsupported");
    assert_eq!(languages[7]["extractor"], Value::Null);
    assert_eq!(languages[7]["indexed_files"], 5);
    assert_eq!(languages[7]["unsupported_files"], 5);
}

fn assert_formats(repo: &Path, json: &str) {
    assert_eq!(status(repo, "json"), json);
    let jsonl = status(repo, "jsonl");
    assert_eq!(jsonl.lines().count(), 1);
    assert_eq!(parse(&jsonl), parse(json));
    assert_eq!(status(repo, "jsonl"), jsonl);
    let compact = status(repo, "compact");
    assert!(compact.contains("\ncoverage:"));
    for item in [
        "rhumbly.treesitter.csharp/23",
        "rhumbly.treesitter.php/20",
        "rhumbly.treesitter.rust/14",
        "dotnet/App.csproj",
        "php/composer.json",
        "rust/Cargo.toml",
        "web/package.json",
    ] {
        assert!(compact.contains(item), "missing {item} in {compact}");
    }
    assert_eq!(status(repo, "compact"), compact);
}

#[cfg(unix)]
fn add_symlink_manifest(repo: &Path, outside: &Path) {
    write(outside, "package.json", "{}");
    std::os::unix::fs::symlink(outside.join("package.json"), repo.join("package.json"))
        .expect("create manifest symlink");
    std::os::unix::fs::symlink(repo.join("rust"), repo.join("linked-package"))
        .expect("create directory symlink");
}

#[cfg(not(unix))]
fn add_symlink_manifest(_: &Path, _: &Path) {}

#[test]
fn default_status_keeps_existing_schema_and_fields() {
    let directory = secure_dir();
    let repo = directory.path();
    let output = rhumbly(repo, &["status", "--format", "json"]);
    assert_eq!(
        parse(&output),
        json!({
            "schema": "rhumbly.status.v1", "freshness": "unavailable", "generation": null,
            "revision": null, "revision_changed": false, "added": 0, "modified": 0,
            "unstable": 0, "deleted": 0, "added_paths": [], "modified_paths": [],
            "deleted_paths": [], "too_deep": 0, "remedy": "run `rhumbly index`"
        })
    );
    assert_eq!(
        rhumbly(repo, &["status"]),
        "status: unavailable  generation -  rev -  +0 ~0 -0  0 unstable  run `rhumbly index`\n"
    );
}

#[test]
fn manifest_results_are_capped_in_path_order_without_an_index() {
    let directory = secure_dir();
    let repo = directory.path();
    for number in (0..257).rev() {
        write(repo, &format!("pkg{number:03}/package.json"), "{}");
    }
    let report = parse(&status(repo, "json"));
    assert_eq!(report["freshness"], "unavailable");
    assert_eq!(report["coverage"]["languages"], json!([]));
    assert_eq!(report["coverage"]["manifests_truncated"], true);
    let expected: Vec<_> = (0..256)
        .map(|number| format!("pkg{number:03}/package.json"))
        .collect();
    assert_eq!(report["coverage"]["manifests"], json!(expected));
    assert!(!repo.join(".rhumbly").exists());
}
