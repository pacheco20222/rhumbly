#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]
//! Compact answers that users of real projects found too long, noisy or wrongly ordered.

use std::{fs, path::Path};

use assert_cmd::Command;
use serde_json::Value;
use tempfile::{TempDir, tempdir};

fn run(repo: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_rhumbly"))
        .arg("--repo")
        .arg(repo)
        .args(args)
        .assert()
        .success();
    String::from_utf8(output.get_output().stdout.clone()).expect("utf-8 output")
}

fn json(repo: &Path, args: &[&str]) -> Value {
    let mut args = args.to_vec();
    args.extend(["--format", "json"]);
    serde_json::from_str(&run(repo, &args)).expect("parse report")
}

fn workspace(files: &[(&str, &str)]) -> TempDir {
    let repo = tempdir().expect("create workspace");
    for (path, source) in files {
        let path = repo.path().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
        fs::write(path, source).expect("write source");
    }
    repo
}

fn indexed(files: &[(&str, &str)]) -> TempDir {
    let repo = workspace(files);
    run(repo.path(), &["index"]);
    repo
}

#[test]
fn app_budget_limits_the_printed_bytes_and_says_how_much_is_shown() {
    let routes: String = (0..30)
        .map(|index| format!("app.MapGet(\"/items/{index:02}\", () => \"a\");\n"))
        .collect();
    let repo = indexed(&[("Program.cs", &routes)]);
    for (format, budget) in [("compact", 400), ("json", 8000), ("jsonl", 8000)] {
        let limit = budget.to_string();
        let text = run(
            repo.path(),
            &["app", "--budget", &limit, "--format", format],
        );
        assert!(text.len() <= budget, "{format}: {} bytes", text.len());
        assert!(text.contains("showing "), "{format}: {text}");
        assert!(text.contains(" of 30 facts"), "{format}: {text}");
    }
    let compact = run(repo.path(), &["app", "--budget", "200"]);
    assert!(compact.starts_with("showing "), "{compact}");
    assert!(compact.len() <= 200, "{compact}");
    let report = json(repo.path(), &["app", "--budget", "8000"]);
    assert_eq!(report["truncated"], true);
    let whole = run(repo.path(), &["app"]);
    assert!(!whole.contains("showing "), "{whole}");
    assert!(whole.contains("/items/29"), "{whole}");

    Command::new(env!("CARGO_BIN_EXE_rhumbly"))
        .arg("--repo")
        .arg(repo.path())
        .args(["app", "--budget", "10"])
        .assert()
        .failure()
        .stdout("");
}

#[test]
fn compact_coverage_and_index_output_leave_out_zeros() {
    let repo = workspace(&[("lib.rs", "fn alpha() {}\n")]);
    let line = run(repo.path(), &["index"]);
    assert!(line.contains("1 files"), "{line}");
    assert!(line.contains("1 extracted"), "{line}");
    for zero in [
        "0 oversized",
        "0 skipped",
        "0 partial",
        "0 failed",
        "0 cached",
    ] {
        assert!(!line.contains(&format!("  {zero}")), "{zero}: {line}");
    }

    let compact = run(repo.path(), &["status", "--coverage"]);
    assert!(compact.contains("\n  rust  "), "{compact}");
    for absent in ["\n  go  ", "\n  php  ", "0 partial", "0 errors"] {
        assert!(!compact.contains(absent), "{absent}: {compact}");
    }
    let report = json(repo.path(), &["status", "--coverage"]);
    let languages = report["coverage"]["languages"].as_array().expect("rows");
    assert!(
        languages.iter().any(|row| row["language"] == "go"),
        "{report}"
    );
}

#[test]
fn partial_files_of_another_language_add_only_a_short_note() {
    let repo = indexed(&[
        ("good.php", "<?php\nfunction alpha() {}\n"),
        ("torn.rs", "fn torn( {\n"),
    ]);
    let footer = run(repo.path(), &["symbol", "alpha"]);
    assert!(
        footer.ends_with(" partial  php fully parsed, other languages not\n"),
        "{footer}"
    );
    // Without a result or a known language, the files are only counted.
    let none = run(repo.path(), &["symbol", "omega"]);
    assert!(
        none.contains("1 of 2 files not fully parsed; see `rhumbly status --coverage`"),
        "{none}"
    );
    let report = json(repo.path(), &["symbol", "alpha"]);
    assert_eq!(report["coverage"]["languages"]["rust"]["partial"], 1);
}

#[test]
fn search_lists_agent_tooling_folders_after_everything_else() {
    let repo = indexed(&[
        (".agents/needle.md", "needle\n"),
        (".claude/skills/a.md", "needle\n"),
        ("nested/.codex/b.md", "needle\n"),
        (".cursor/c.md", "needle\n"),
        (".gemini/d.md", "needle\n"),
        (".github/e.yml", "needle\n"),
        ("src/z.rs", "// needle\n"),
    ]);
    let paths = |args: &[&str]| -> Vec<String> {
        json(repo.path(), args)["results"]
            .as_array()
            .expect("results")
            .iter()
            .map(|hit| hit["path"].as_str().expect("path").to_owned())
            .collect()
    };
    assert_eq!(
        paths(&["search", "needle", "--mode", "literal"]),
        [
            ".github/e.yml",
            "src/z.rs",
            ".agents/needle.md",
            ".claude/skills/a.md",
            ".cursor/c.md",
            ".gemini/d.md",
            "nested/.codex/b.md",
        ]
    );
    // In auto mode a tooling path hit also comes after ordinary content hits.
    assert_eq!(
        paths(&["search", "needle", "--limit", "2"]),
        [".github/e.yml", "src/z.rs"]
    );
}

#[test]
fn architecture_ranks_modules_by_code_files_and_counts_the_others() {
    let mut files = vec![
        ("src/a.rs".to_owned(), "fn a() {}\n"),
        ("src/b.rs".to_owned(), "fn b() {}\n"),
        ("tools/c.rs".to_owned(), "fn c() {}\n"),
    ];
    files.extend((0..9).map(|index| (format!("fixtures/{index}.json"), "{}\n")));
    let files: Vec<_> = files
        .iter()
        .map(|(path, source)| (path.as_str(), *source))
        .collect();
    let repo = indexed(&files);
    let text = run(repo.path(), &["architecture"]);
    assert!(
        text.contains("\nlargest: src (2 files), tools (1)\n"),
        "{text}"
    );
    assert!(
        text.contains("\nwithout code: 9 files in 1 module\n"),
        "{text}"
    );
    let full = run(repo.path(), &["architecture", "--full"]);
    assert!(full.contains("module fixtures (9 files, 0 code)"), "{full}");
    let report = json(repo.path(), &["architecture"]);
    let fixtures = &report["modules"][0];
    assert_eq!(
        (&fixtures["files"], &fixtures["code_files"]),
        (&9.into(), &0.into())
    );
}

#[test]
fn status_coverage_lists_the_files_the_footer_counts() {
    let mut files: Vec<(String, &str)> = (0..23)
        .map(|index| (format!("torn_{index:02}.rs"), "fn torn( {\n"))
        .collect();
    files.push(("good.rs".to_owned(), "fn alpha() {}\n"));
    let files: Vec<_> = files
        .iter()
        .map(|(path, source)| (path.as_str(), *source))
        .collect();
    let repo = indexed(&files);
    let compact = run(repo.path(), &["status", "--coverage"]);
    assert!(compact.contains("\n    partly: torn_00.rs\n"), "{compact}");
    assert!(compact.contains("\n    partly: torn_19.rs\n"), "{compact}");
    assert!(!compact.contains("torn_20.rs"), "{compact}");
    assert!(compact.contains("\n    and 3 more"), "{compact}");
    let report = json(repo.path(), &["status", "--coverage"]);
    let rust = report["coverage"]["languages"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["language"] == "rust")
        .expect("rust row");
    assert_eq!(rust["partial_paths"].as_array().map(Vec::len), Some(23));
    assert!(rust.get("failed_paths").is_none(), "{rust}");
}
