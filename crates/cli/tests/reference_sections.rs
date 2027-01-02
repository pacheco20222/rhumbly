#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use std::{fs, path::Path};

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

fn rhumbly(repo: &Path, args: &[&str]) -> Command {
    let mut process = Command::new(env!("CARGO_BIN_EXE_rhumbly"));
    process.args(args).arg("--repo").arg(repo);
    process
}

fn indexed(files: &[(&str, &str)]) -> TempDir {
    let repo = tempdir().expect("create workspace");
    for (path, source) in files {
        fs::write(repo.path().join(path), source).expect("write fixture");
    }
    rhumbly(repo.path(), &["index"]).assert().success();
    repo
}

fn stdout(repo: &Path, args: &[&str]) -> String {
    let result = rhumbly(repo, args).assert().success();
    String::from_utf8(result.get_output().stdout.clone()).expect("utf-8 stdout")
}

fn report(repo: &Path, args: &[&str]) -> Value {
    let mut args = args.to_vec();
    args.extend(["--format", "json"]);
    serde_json::from_str(&stdout(repo, &args)).expect("JSON report")
}

fn reference_repo() -> TempDir {
    indexed(&[
        (
            "types.ts",
            "export type Parcel = string;\nexport type Hidden = string;\n",
        ),
        (
            "consumer.ts",
            "import type { Parcel } from './types';\nlet next: Parcel;\nlet wrong: ParcelLabel;\n// Parcel and Hidden\nconst label = 'Parcel';\n",
        ),
        ("other.ts", "let previous: import('./types').Parcel;\n"),
        ("script.js", "let previous = PARCEL;\n"),
        (
            "calls.ts",
            "function finish() {}\nfinish();\nconst alias = finish;\n",
        ),
    ])
}

fn caller_repo() -> TempDir {
    indexed(&[
        (
            "types.cs",
            "interface ISender { void Send(); }\ninterface IUnrelated { void Send(); }\ninterface ISpecialized : ISender {}\nclass Sender : ISpecialized { public void Send() {} }\nclass OtherSender : IUnrelated { public void Send() {} }\nclass StaticSender : ISender { public static void Send() {} }\n",
        ),
        (
            "one.cs",
            "class ClientOne { void Run(ISender sender) { sender.Send(); sender.Send(); } }\n",
        ),
        (
            "two.cs",
            "class ClientTwo { void Run(ISender sender) { sender.Send(); } }\n",
        ),
        (
            "three.cs",
            "class ClientThree { void Run(ISender sender) { sender.Send(); } }\n",
        ),
        (
            "four.cs",
            "class ClientFour { void Run(ISender sender) { sender.Send(); } }\n",
        ),
        (
            "direct.cs",
            "class ClientDirect { void Run(Sender sender) { sender.Send(); } }\n",
        ),
        (
            "unrelated.cs",
            "class ClientOther { void Run(IUnrelated sender, OtherSender other) { sender.Send(); other.Send(); } }\n",
        ),
    ])
}

#[test]
fn refs_labels_type_mentions_separately_and_excludes_declarations_and_trivia() {
    let repo = reference_repo();
    let compact = stdout(repo.path(), &["refs", "Parcel"]);
    assert!(
        compact.contains("text only, not links: 3 lines in 2 files"),
        "{compact}"
    );

    let result = report(repo.path(), &["refs", "Parcel"]);
    assert_eq!(result["results"], json!([]));
    let mut locations: Vec<_> = result["text_matches"]
        .as_array()
        .expect("text matches")
        .iter()
        .map(|hit| {
            assert_eq!(hit["provenance"]["certainty"], "candidate");
            (
                hit["path"].as_str().expect("path"),
                hit["line"].as_u64().expect("line"),
            )
        })
        .collect();
    locations.sort_unstable();
    assert_eq!(
        locations,
        [("consumer.ts", 1), ("consumer.ts", 2), ("other.ts", 1)]
    );

    for query in [
        &["refs", "Parcel", "--qualifier", "types"][..],
        &["refs", "finish"],
        &["refs", "Hidden"],
    ] {
        let compact = stdout(repo.path(), query);
        assert!(!compact.contains("text only, not links"), "{compact}");
    }
}

#[test]
fn refs_text_matches_honor_filters_limit_budget_and_freshness() {
    let repo = reference_repo();
    let javascript = report(
        repo.path(),
        &["refs", "Parcel", "--lang", "javascript", "--ignore-case"],
    );
    assert_eq!(
        javascript["text_matches"]
            .as_array()
            .expect("text matches")
            .len(),
        1
    );
    assert_eq!(javascript["text_matches"][0]["path"], "script.js");
    let limited = report(repo.path(), &["refs", "Parcel", "--limit", "1"]);
    assert_eq!(
        limited["text_matches"]
            .as_array()
            .expect("text matches")
            .len(),
        1
    );

    let cut = report(repo.path(), &["refs", "Parcel", "--budget", "64"]);
    assert_eq!(cut["truncation"]["reason"], "budget");
    assert!(cut["budget"]["used"].as_u64().expect("used bytes") <= 64);

    fs::write(repo.path().join("consumer.ts"), "let changed = 42;\n").expect("edit fixture");
    rhumbly(repo.path(), &["refs", "Parcel", "--strict"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("run `rhumbly index`"));
}

#[test]
fn callers_points_to_base_declarations_without_linking_their_calls() {
    let repo = caller_repo();
    let reported = report(repo.path(), &["callers", "Sender.Send"]);
    assert_eq!(
        reported["base_declarations"],
        json!(["ISender.Send"]),
        "{reported}"
    );
    let linked: Vec<_> = reported["results"]
        .as_array()
        .expect("links")
        .iter()
        .flat_map(|group| group["links"].as_array().expect("group links"))
        .filter(|link| link["target"]["resolution"] != "name_match")
        .map(|link| link["site"]["path"].as_str().expect("path"))
        .collect();
    assert_eq!(linked, ["direct.cs"], "{reported}");
    let text = stdout(repo.path(), &["callers", "Sender.Send"]);
    let first = text.lines().next().expect("notice");
    assert!(first.starts_with("calls through a base type"), "{text}");
    assert!(
        first.ends_with(": `rhumbly callers ISender.Send`"),
        "{text}"
    );
    // The suggested command lists the calls.
    let base = report(repo.path(), &["callers", "ISender.Send"]);
    assert!(base.get("base_declarations").is_none(), "{base}");
    assert!(base.to_string().contains("four.cs"), "{base}");
}

#[test]
fn caller_reports_drift_even_when_changed_base_is_only_used_by_the_hint() {
    let repo = indexed(&[
        ("sender.cs", "interface ISender { void Send(); }\n"),
        (
            "mail.cs",
            "class Mail : ISender { public void Send() {} }\n",
        ),
    ]);
    let sender = repo.path().join("sender.cs");
    fs::write(sender, "interface ISender { void Send(); } // changed\n").expect("change");
    let reported = report(repo.path(), &["callers", "Mail.Send"]);
    assert_eq!(reported["snapshot"]["freshness"], "stale", "{reported}");
    assert_eq!(reported["skipped"]["stale_files"], 0, "{reported}");
}

#[test]
fn the_pointer_is_short_in_a_repository_with_many_bases_of_one_name() {
    let mut source =
        String::from("namespace N { class Mail : ISender { public void Send() {} } }\n");
    for number in 0..1_200 {
        source.push_str(&format!(
            "namespace N{number} {{ interface ISender {{ void Send(); }} class C{number} {{ void Send() {{}} }} }}\n"
        ));
    }
    let repo = indexed(&[("a.cs", source.as_str())]);
    let reported = report(repo.path(), &["callers", "N.Mail.Send", "--budget", "2048"]);
    let names = reported["base_declarations"].as_array().expect("names");
    assert_eq!(names.len(), 3, "{reported}");
    assert_eq!(reported["more_base_declarations"], true, "{reported}");
    let tight = report(repo.path(), &["callers", "N.Mail.Send", "--budget", "100"]);
    assert!(tight.get("base_declarations").is_none(), "{tight}");
}

#[test]
fn callers_without_a_declaring_base_type_has_no_pointer() {
    let repo = indexed(&[(
        "a.php",
        "<?php\nclass Base { function other() {} }\nclass Child extends Base { function run() {} }\nclass Sibling { function run() {} }\nfunction go(Child $c) { $c->run(); }\n",
    )]);
    for query in ["Child.run", "Sibling.run", "run", "Base.other"] {
        let reported = report(repo.path(), &["callers", query]);
        assert!(reported.get("base_declarations").is_none(), "{reported}");
    }
}

#[test]
fn compact_text_matches_stay_within_the_budget() {
    let files: Vec<_> = (1..=200)
        .map(|number| {
            (
                format!("f{number}.cs"),
                format!("class U{number} {{ void M(Widget w) {{}} }}\n"),
            )
        })
        .chain([("a.cs".to_owned(), "class Widget {}\n".to_owned())])
        .collect();
    let files: Vec<_> = files
        .iter()
        .map(|(path, source)| (path.as_str(), source.as_str()))
        .collect();
    let repo = indexed(&files);
    for budget in [512, 1024, 2048] {
        let limit = budget.to_string();
        let text = stdout(
            repo.path(),
            &["refs", "Widget", "--limit", "250", "--budget", &limit],
        );
        let printed: usize = text
            .lines()
            .filter(|line| !line.starts_with("showing ") && !line.starts_with("-- "))
            .map(|line| line.len() + 1)
            .sum();
        assert!(printed <= budget, "{printed} > {budget}\n{text}");
    }
}

#[test]
fn mcp_stdio_returns_the_same_reference_sections_as_cli_json() {
    for (repo, tool, query, field) in [
        (reference_repo(), "refs", "Parcel", "text_matches"),
        (caller_repo(), "callers", "Sender.Send", "base_declarations"),
    ] {
        let expected = report(repo.path(), &[tool, query]);
        let input = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": {"query": query}}}),
        ]
        .map(|request| format!("{request}\n"))
        .concat();
        let session = rhumbly(repo.path(), &["mcp"])
            .write_stdin(input)
            .assert()
            .success();
        let stdout = std::str::from_utf8(&session.get_output().stdout).expect("MCP stdout");
        let response = stdout
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("JSON-RPC"))
            .find(|response| response["id"] == 2)
            .expect("tool response");
        let actual: Value = serde_json::from_str(
            response["result"]["content"][0]["text"]
                .as_str()
                .expect("tool text"),
        )
        .expect("JSON report");

        assert!(!expected[field].as_array().expect("CLI section").is_empty());
        assert_eq!(actual[field], expected[field]);
    }
}
