#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

use std::{fs, path::Path};

use assert_cmd::Command;
use serde_json::Value;

fn rhumbly(repo: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rhumbly"));
    command.args(args).arg("--repo").arg(repo);
    command
}

fn report(repo: &Path, args: &[&str]) -> Value {
    let result = rhumbly(repo, args)
        .args(["--format", "json"])
        .assert()
        .success();
    serde_json::from_slice(&result.get_output().stdout).expect("parse report")
}

#[test]
fn mixed_scripting_workspace_returns_language_scoped_source_evidence() {
    let repo = tempfile::tempdir().expect("create workspace");
    let path = repo.path();
    for (file, source) in [
        (
            "service.ts",
            "interface Sender {}\nclass Service implements Sender { send() {} }\nclass Other { send() {} }\nfunction run(service: Service) { service.send(); }\n",
        ),
        (
            "service.js",
            "class Service { send() {} }\nfunction run() { const service = new Service(); service.send(); }\n",
        ),
        (
            "service.py",
            "class Service:\n    def send(self): pass\n\ndef run(service: Service):\n    service.send()\n",
        ),
        ("view.tsx", "const View = () => <main />;\n"),
        ("service.rs", "fn send() {}\nfn run() { send(); }\n"),
    ] {
        fs::write(path.join(file), source).expect("write fixture");
    }
    rhumbly(path, &["index"]).assert().success();

    for (language, version, filename, kind, match_count) in [
        ("typescript", 5, "service.ts", "function_declaration", 1),
        ("javascript", 5, "service.js", "function_declaration", 1),
        ("python", 5, "service.py", "function_definition", 2),
    ] {
        let symbols = report(path, &["symbol", "Service.send", "--lang", language]);
        let hits = symbols["results"].as_array().expect("symbols");
        assert_eq!(hits.len(), 1, "{symbols}");
        assert_eq!(hits[0]["path"], filename);
        assert_eq!(
            hits[0]["provenance"]["extractor"],
            format!("rhumbly.treesitter.{language}/{version}")
        );

        let query = format!("({kind} name: (identifier) @name)");
        let search = report(
            path,
            &["search", &query, "--mode", "ast", "--language", language],
        );
        let hits = search["results"].as_array().expect("AST matches");
        assert_eq!(hits.len(), match_count, "{search}");
        assert!(hits.iter().all(|hit| hit["path"] == filename), "{search}");
    }

    let jsx = report(
        path,
        &[
            "search",
            "(jsx_self_closing_element name: (identifier) @tag)",
            "--mode",
            "ast",
            "--language",
            "typescript",
        ],
    );
    let hits = jsx["results"].as_array().expect("JSX matches");
    assert_eq!(hits.len(), 1, "{jsx}");
    assert_eq!(hits[0]["path"], "view.tsx");

    let implementations = report(path, &["implementations", "Sender"]);
    assert_eq!(implementations["results"][0]["name"], "Service");
    assert_eq!(implementations["results"][0]["path"], "service.ts");

    let callers = report(path, &["callers", "Service.send", "--lang", "typescript"]);
    let links = callers["results"][0]["links"]
        .as_array()
        .expect("caller links");
    assert_eq!(links.len(), 1, "{callers}");

    let callees = report(path, &["callees", "run", "--lang", "typescript"]);
    let calls = callees["results"].as_array().expect("callee results");
    assert_eq!(calls.len(), 1, "{callees}");
    let targets = calls[0]["targets"].as_array().expect("callee targets");
    assert_eq!(targets.len(), 1, "{callees}");
    assert_eq!(calls[0]["total"]["count"], 2);
    assert_eq!(targets[0]["definition"]["qualified_name"], "Service.send");
    assert_eq!(targets[0]["certainty"], "inferred");

    let context = report(
        path,
        &["context", "change Service.send", "--lang", "python"],
    );
    let items = context["items"].as_array().expect("context items");
    assert!(
        items.iter().any(|item| {
            item["unit"]["symbol"]["qualified_name"] == "Service.send"
                && item["text"]
                    .as_str()
                    .is_some_and(|source| source.contains("def send(self): pass"))
        }),
        "{context}"
    );
}

#[test]
fn identical_source_bytes_respect_language_filters_for_module_extensions() {
    let repo = tempfile::tempdir().expect("create workspace");
    let path = repo.path();
    for file in ["shared.mts", "shared.cjs"] {
        fs::write(path.join(file), "function shared() {}\n").expect("write fixture");
    }
    rhumbly(path, &["index"]).assert().success();

    for (language, filename) in [("typescript", "shared.mts"), ("javascript", "shared.cjs")] {
        let symbols = report(path, &["symbol", "shared", "--lang", language]);
        let hits = symbols["results"].as_array().expect("symbols");
        assert_eq!(hits.len(), 1, "{symbols}");
        assert_eq!(hits[0]["path"], filename);

        let search = report(
            path,
            &[
                "search",
                "(function_declaration name: (identifier) @name)",
                "--mode",
                "ast",
                "--language",
                language,
            ],
        );
        let hits = search["results"].as_array().expect("AST matches");
        assert_eq!(hits.len(), 1, "{search}");
        assert_eq!(hits[0]["path"], filename);
    }
}

#[test]
fn go_receiver_narrows_same_name_calls_to_the_written_receiver_type() {
    let repo = tempfile::tempdir().expect("create workspace");
    let path = repo.path();
    fs::write(
        path.join("service.go"),
        "package service
type Worker struct{}
type Other struct{}
func (w *Worker) Send(first, second int) {}
func (o *Other) Send(first, second int) {}
func run(worker *Worker) { worker.Send(1, 2) }
",
    )
    .expect("write Go source");
    rhumbly(path, &["index"]).assert().success();

    let report = report(path, &["callees", "run", "--lang", "go"]);
    let targets = report["results"][0]["targets"]
        .as_array()
        .expect("callee targets");
    assert_eq!(targets.len(), 1, "{report}");
    let name = targets[0]["definition"]["qualified_name"]
        .as_str()
        .expect("qualified method");
    assert!(name.ends_with("Worker.Send"), "{report}");
    assert_eq!(targets[0]["certainty"], "inferred");
}

#[test]
fn go_ast_search_returns_go_source() {
    let repo = tempfile::tempdir().expect("create workspace");
    let path = repo.path();
    fs::write(path.join("service.go"), "package service\nfunc send() {}\n")
        .expect("write Go source");
    rhumbly(path, &["index"]).assert().success();

    let search = report(
        path,
        &[
            "search",
            "(function_declaration name: (identifier) @name)",
            "--mode",
            "ast",
            "--language",
            "go",
        ],
    );
    let hits = search["results"].as_array().expect("AST matches");
    assert_eq!(hits.len(), 1, "{search}");
    assert_eq!(hits[0]["path"], "service.go");
}
