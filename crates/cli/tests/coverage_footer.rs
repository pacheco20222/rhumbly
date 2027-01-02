#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]
//! The last line of a structural answer says in a few words what the index could not parse (FR-11).

use std::{fs, path::Path};

use assert_cmd::Command;
use serde_json::Value;
use tempfile::{TempDir, tempdir};

const COMMANDS: [&[&str]; 6] = [
    &["symbol", "alpha"],
    &["refs", "alpha"],
    &["callers", "alpha"],
    &["callees", "alpha"],
    &["implementations", "Base"],
    &["path", "alpha", "alpha"],
];

fn repo(files: &[(&str, &str)]) -> TempDir {
    let repo = tempdir().expect("create workspace");
    for (path, source) in files {
        fs::write(repo.path().join(path), source).expect("write source");
    }
    run(repo.path(), &["index"]);
    repo
}

/// Standard output and standard error.
fn run(repo: &Path, args: &[&str]) -> (String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_rhumbly"))
        .args(args)
        .arg("--repo")
        .arg(repo)
        .assert()
        .success();
    let output = output.get_output();
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).expect("utf-8 output");
    (text(&output.stdout), text(&output.stderr))
}

fn footer(repo: &Path, args: &[&str]) -> String {
    let (text, _) = run(repo, args);
    text.lines()
        .find(|line| line.starts_with("-- "))
        .expect("footer")
        .to_owned()
}

/// Nine PHP files, eight of them broken, and one JavaScript file over the size limit.
fn damaged() -> TempDir {
    let repo = tempdir().expect("create workspace");
    let write = |path: &str, source: &str| {
        fs::write(repo.path().join(path), source).expect("write source");
    };
    write("good.php", "<?php class Base {}\nfunction alpha() {}\n");
    for index in 0..8 {
        write(
            &format!("a_rather_long_name_for_a_broken_file_{index}.php"),
            "<?php function beta() {}\nfunction torn( {\n",
        );
    }
    write("bundle.js", &" ".repeat(1_048_577));
    run(repo.path(), &["index"]);
    repo
}

#[test]
fn a_fully_parsed_index_adds_nothing_to_the_footer() {
    let repo = repo(&[("lib.rs", "struct Base;\nfn alpha() {}\n")]);
    for args in COMMANDS {
        let footer = footer(repo.path(), args);
        for noise in ["0/0", "1/1", "partial", "extracted", "parsed", "csharp"] {
            assert!(!footer.contains(noise), "{args:?}: {footer}");
        }
    }
    assert_eq!(
        footer(repo.path(), COMMANDS[0]),
        "-- 1 results generation 1"
    );
}

#[test]
fn one_file_that_was_not_fully_parsed_is_named() {
    let repo = repo(&[
        ("lib.rs", "struct Base;\nfn alpha() {}\n"),
        ("broken.rs", "fn torn( {\n"),
    ]);
    for args in COMMANDS {
        let footer = footer(repo.path(), args);
        assert!(
            footer.contains(" partial  not fully parsed: rust 1 of 2 files partly (broken.rs); see `rhumbly status --coverage`"),
            "{args:?}: {footer}"
        );
        assert_eq!(footer.matches("partial").count(), 1, "{args:?}: {footer}");
    }
}

#[test]
fn many_files_are_counted_by_language_and_not_listed() {
    let repo = damaged();
    for args in COMMANDS {
        let footer = footer(repo.path(), args);
        // Only the language of the definition can hide a result about it. `refs` and `path` look up names
        // without a definition, so every language can.
        let others = match args[0] {
            "refs" | "path" => ", javascript 1 of 1 files not at all (bundle.js)",
            _ => "",
        };
        assert!(
            footer.ends_with(&format!(
                "  not fully parsed: php 8 of 9 files partly{others}; see `rhumbly status --coverage`"
            )),
            "{args:?}: {footer}"
        );
        assert!(!footer.contains("a_rather_long"), "{args:?}: {footer}");
        assert!(footer.len() < 200, "{args:?}: {footer}");
    }
    let (json, _) = run(repo.path(), &["symbol", "alpha", "--format", "json"]);
    let report: Value = serde_json::from_str(&json).expect("parse report");
    let php = &report["coverage"]["languages"]["php"];
    assert_eq!(php["partial_paths"].as_array().map(Vec::len), Some(5));
}

#[test]
fn a_language_filter_limits_the_note_to_that_language() {
    let repo = damaged();
    for command in ["symbol", "refs", "callers", "callees"] {
        let footer = footer(repo.path(), &[command, "alpha", "--lang", "javascript"]);
        assert!(footer.contains("javascript 1 of 1 files"), "{footer}");
        assert!(!footer.contains("php"), "{footer}");
    }
}

#[test]
fn calls_say_when_only_other_languages_are_incomplete() {
    let repo = repo(&[
        ("good.php", "<?php\nfunction alpha() {}\n"),
        ("torn.rs", "fn torn( {\n"),
    ]);
    for command in ["symbol", "callers", "callees"] {
        let footer = footer(repo.path(), &[command, "alpha"]);
        assert!(
            footer.ends_with(" partial  php fully parsed, other languages not"),
            "{command}: {footer}"
        );
    }
}

#[test]
fn a_scope_without_any_source_file_says_so() {
    let rust = repo(&[("lib.rs", "fn alpha() {}\n")]);
    for command in ["symbol", "refs"] {
        let footer = footer(rust.path(), &[command, "alpha", "--lang", "go"]);
        assert!(
            footer.ends_with("  no go files indexed"),
            "{command}: {footer}"
        );
    }
    let text = repo(&[("notes.txt", "alpha\n")]);
    let footer = footer(text.path(), &["symbol", "alpha"]);
    assert!(
        footer.ends_with("  no files in a supported language indexed"),
        "{footer}"
    );
}

#[test]
fn a_changed_file_marks_the_report_stale() {
    let repo = repo(&[("lib.rs", "fn alpha() {}\n")]);
    fs::write(repo.path().join("lib.rs"), "fn alpha() { }\n").expect("change source");
    for command in ["symbol", "callers"] {
        let (text, warning) = run(repo.path(), &[command, "alpha"]);
        assert!(text.starts_with("index is behind the worktree: 0 added, 1 modified, 0 deleted"));
        assert!(text.lines().last().expect("footer").contains(" stale"));
        assert!(warning.is_empty(), "{command}: {warning}");
    }
}

#[test]
fn the_warning_says_when_indexing_again_cannot_help() {
    let repo = damaged();
    let (_, warning) = run(repo.path(), &["symbol", "alpha"]);
    assert_eq!(
        warning,
        "warning: missing extractions for 1 of 1 javascript files; `rhumbly index` helps unless they are over 1 MiB, unreadable or too slow to parse\n"
    );
}

#[test]
fn a_query_without_a_result_or_a_language_gets_counts_only() {
    let repo = repo(&[
        ("lib.rs", "fn alpha() {}\n"),
        ("broken.rs", "fn torn( {\n"),
        ("broken.php", "<?php function torn( {\n"),
    ]);
    let short = "  2 of 3 files not fully parsed; see `rhumbly status --coverage`";
    for command in ["symbol", "refs", "callers", "callees"] {
        let footer = footer(repo.path(), &[command, "nowhere"]);
        assert!(footer.ends_with(short), "{command}: {footer}");
        assert!(!footer.contains("broken"), "{command}: {footer}");
    }
    let asked = footer(repo.path(), &["symbol", "nowhere", "--lang", "rust"]);
    assert!(
        asked.contains("rust 1 of 2 files partly (broken.rs)"),
        "{asked}"
    );
}
