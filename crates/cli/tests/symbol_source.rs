#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]
//! `rhumbly symbol --source` prints whole definitions, and says so when it cannot (FR-03, FR-11).

use std::{fmt::Write as _, fs, path::Path};

use assert_cmd::Command;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

fn rhumbly(repo: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_rhumbly"))
        .args(args)
        .arg("--repo")
        .arg(repo)
        .assert()
        .success();
    String::from_utf8(output.get_output().stdout.clone()).expect("utf-8 output")
}

fn repo(files: &[(&str, &[u8])]) -> TempDir {
    let repo = tempdir().expect("create workspace");
    for (path, source) in files {
        fs::write(repo.path().join(path), source).expect("write source");
    }
    rhumbly(repo.path(), &["index"]);
    repo
}

fn json(repo: &Path, args: &[&str]) -> Value {
    let text = rhumbly(repo, &[args, &["--format", "json"]].concat());
    serde_json::from_str(&text).expect("parse report")
}

/// Compact output between the definition line and the footer.
fn numbered(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| line.starts_with(|first: char| first.is_ascii_digit()))
        .collect()
}

/// A function of `lines` lines that starts on line 3.
fn long_function(lines: usize) -> String {
    let mut source = String::from("struct Before;\n\nfn long() {\n");
    for index in 0..lines - 2 {
        writeln!(source, "    step({index});").expect("write line");
    }
    source.push_str("}\n");
    source
}

#[test]
fn a_method_is_printed_whole_with_its_own_indentation_and_line_numbers() {
    let source = "<?php\nclass Sale {\n\t#[Audited]\n\tpublic function post($id) {\n\t\tif ($id) {\n\n\t\t\t$name = \"ñ 😀\";\n\t\t}\n\t}\n}\n";
    let repo = repo(&[("Sale.php", source.as_bytes())]);
    let text = rhumbly(repo.path(), &["symbol", "post", "--source"]);
    assert!(
        text.starts_with("Sale.php:4:18: method Sale.post  "),
        "{text}"
    );
    assert_eq!(
        numbered(&text),
        [
            "3\t\t#[Audited]",
            "4\t\tpublic function post($id) {",
            "5\t\t\tif ($id) {",
            "6\t",
            "7\t\t\t\t$name = \"ñ 😀\";",
            "8\t\t\t}",
            "9\t\t}",
        ],
        "{text}"
    );
    assert_eq!(
        json(repo.path(), &["symbol", "post", "--source"])["results"][0]["source"],
        json!({
            "text": "\t#[Audited]\n\tpublic function post($id) {\n\t\tif ($id) {\n\n\t\t\t$name = \"ñ 😀\";\n\t\t}\n\t}",
            "first_line": 3,
            "last_line": 9,
            "total_lines": 7,
            "truncated": false,
        })
    );
}

#[test]
fn code_before_the_definition_on_its_line_is_not_part_of_the_source() {
    let repo = repo(&[("lib.rs", b"mod a { fn one() {} }\nfn two() {}")]);
    let text = rhumbly(repo.path(), &["symbol", "one", "--source"]);
    assert_eq!(numbered(&text), ["1\tfn one() {}"], "{text}");
}

#[test]
fn a_definition_over_the_budget_shows_whole_lines_and_says_which() {
    let repo = repo(&[("lib.rs", long_function(600).as_bytes())]);
    let args = ["symbol", "long", "--source", "--budget"];
    for format in ["compact", "json"] {
        let text = rhumbly(
            repo.path(),
            &[&args[..], &["2000", "--format", format]].concat(),
        );
        let notices: Vec<String> = if format == "json" {
            let report: Value = serde_json::from_str(&text).expect("parse report");
            let source = &report["results"][0]["source"];
            assert_eq!(source["truncated"], true);
            assert_eq!(source["total_lines"], 600);
            let shown = source["text"].as_str().expect("source text");
            assert!(long_function(600).contains(shown));
            serde_json::from_value(report["notices"].clone()).expect("notices")
        } else {
            let lines = numbered(&text);
            assert_eq!(lines[0], "3\tfn long() {");
            assert!(lines.len() > 50, "{text}");
            assert_eq!(
                lines[lines.len() - 1],
                format!("{}\t    step({});", lines.len() + 2, lines.len() - 2)
            );
            assert!(
                text.contains(&format!(
                    "the source of `long` in lib.rs is cut: lines 3-{} of 3-602",
                    lines.len() + 2
                )),
                "{text}"
            );
            text.lines().take(2).map(str::to_owned).collect()
        };
        let (_, budget) = notices[0]
            .split_once("use --budget ")
            .expect("suggested budget");
        let whole = rhumbly(
            repo.path(),
            &[&args[..], &[budget, "--format", format]].concat(),
        );
        assert!(!whole.contains("showing "), "{whole}");
        assert!(whole.contains("step(597)"), "{whole}");
    }
}

#[test]
fn a_line_longer_than_the_budget_is_reported_and_not_cut_inside() {
    let source = format!("fn wide() {{ call(\"{}\"); }}\n", "x".repeat(5_000));
    let repo = repo(&[("lib.rs", source.as_bytes())]);
    let text = rhumbly(
        repo.path(),
        &["symbol", "wide", "--source", "--budget", "2000"],
    );
    assert!(
        text.starts_with("showing 0 of 1 definitions (stopped by budget)"),
        "{text}"
    );
    assert!(numbered(&text).is_empty(), "{text}");
}

#[test]
fn line_endings_are_not_shown_but_terminal_controls_stay_escaped() {
    let source =
        "fn odd() {\r\n    let a = \"\u{1b}[31m\";\r\n    // \u{202e}x\ry\u{2028}z\r\n}\r\n";
    let repo = repo(&[("lib.rs", source.as_bytes())]);
    let expected = [
        "fn odd() {",
        "    let a = \"\\u{1b}[31m\";",
        "    // \\u{202e}x\\u{d}y\\u{2028}z",
        "}",
    ];
    let text = rhumbly(repo.path(), &["symbol", "odd", "--source"]);
    let lines: Vec<_> = expected
        .iter()
        .enumerate()
        .map(|(index, line)| format!("{}\t{line}", index + 1))
        .collect();
    assert_eq!(numbered(&text), lines, "{text}");

    let text = rhumbly(repo.path(), &["symbol", "odd", "--snippet"]);
    let lines: Vec<_> = expected.iter().map(|line| format!("  {line}")).collect();
    assert_eq!(text.lines().skip(1).take(4).collect::<Vec<_>>(), lines);
}

#[test]
fn json_keeps_the_exact_bytes_of_source_and_snippet() {
    let definition = "fn odd() {\r\n\tlet a = \"\u{1b}\";\r\n}";
    let repo = repo(&[("lib.rs", format!("{definition}\r\n").as_bytes())]);
    let source = json(repo.path(), &["symbol", "odd", "--source"]);
    assert_eq!(source["results"][0]["source"]["text"], definition);
    assert!(source["results"][0].get("snippet").is_none());
    let snippet = json(repo.path(), &["symbol", "odd", "--snippet"]);
    assert_eq!(
        snippet["results"][0]["snippet"],
        json!({"text": definition, "truncated": false})
    );
    assert!(snippet["results"][0].get("source").is_none());
}

#[test]
fn definitions_sharing_a_name_are_all_shown_or_the_rest_is_counted() {
    let second = long_function(40).replace("step", "other");
    let repo = repo(&[
        ("a.rs", long_function(40).as_bytes()),
        ("b.rs", second.as_bytes()),
        ("c.rs", b"fn long() {}\n"),
    ]);
    let args = ["symbol", "long", "--source"];
    let whole = rhumbly(repo.path(), &args);
    assert_eq!(numbered(&whole).len(), 81, "{whole}");
    assert!(!whole.contains("showing "), "{whole}");

    let cut = rhumbly(repo.path(), &[&args[..], &["--budget", "1000"]].concat());
    assert!(
        cut.starts_with("showing 2 of 3 definitions (stopped by budget); "),
        "{cut}"
    );
    assert!(cut.contains("`long` in b.rs is cut: lines 3-"), "{cut}");
}

#[test]
fn a_file_that_is_not_utf8_is_shown_with_a_warning() {
    let source = b"<?php\nfunction year() {\n  return 'a\xf1o';\n}\n";
    let repo = repo(&[("a.php", source)]);
    let text = rhumbly(repo.path(), &["symbol", "year", "--source"]);
    assert!(
        text.starts_with("the source of `year` in a.php is not valid UTF-8"),
        "{text}"
    );
    assert_eq!(numbered(&text)[1], "3\t  return 'a\u{fffd}o';");
}

#[test]
fn a_file_changed_since_the_index_is_not_shown_and_is_counted() {
    let repo = repo(&[
        ("a.rs", b"fn same() { old(); }\n"),
        ("b.rs", b"fn same() { kept(); }\n"),
    ]);
    fs::write(repo.path().join("a.rs"), "fn same() { new(); }\n").expect("change source");
    let text = rhumbly(repo.path(), &["symbol", "same", "--source"]);
    assert_eq!(numbered(&text), ["1\tfn same() { kept(); }"], "{text}");
    assert!(text.starts_with("index is behind the worktree: 0 added, 1 modified, 0 deleted"));
}

#[test]
fn the_suggested_budget_counts_each_hidden_definition_at_its_own_size() {
    let long = long_function(700);
    let wide = format!("fn wide() {{ call(\"{}\"); }}\n", "x".repeat(20_000));
    let mut files = vec![
        ("a.rs".to_owned(), long),
        ("wide.rs".to_owned(), wide),
        ("z.rs".to_owned(), "fn wide() {\n}\n".to_owned()),
    ];
    files.extend((0..90).map(|index| (format!("b{index}.rs"), "fn long() {\n}\n".to_owned())));
    let files: Vec<_> = files
        .iter()
        .map(|(path, source)| (path.as_str(), source.as_bytes()))
        .collect();
    let repo = repo(&files);
    for (name, shown, total) in [("long", 1, 91), ("wide", 0, 2)] {
        for format in ["compact", "json"] {
            let args = ["symbol", name, "--source", "--format", format, "--budget"];
            let cut = rhumbly(repo.path(), &[&args[..], &["9000"]].concat());
            assert!(
                cut.contains(&format!("showing {shown} of {total} definitions")),
                "{cut}"
            );
            let (_, advice) = cut.split_once("(stopped by budget); use ").expect("advice");
            let flags = advice.split(['\n', '"']).next().expect("flags");
            let budget = flags.rsplit(' ').next().expect("budget");
            let budget: usize = budget.parse().expect("budget number");
            assert!(budget < 150_000, "{name} {format}: {budget}");
            let mut whole = vec!["symbol", name, "--source", "--format", format];
            whole.extend(flags.split(' '));
            let text = rhumbly(repo.path(), &whole);
            assert!(!text.contains("showing "), "{text}");
        }
    }
}
