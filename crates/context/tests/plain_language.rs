#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

//! Plain-language tasks (FR-07): the responsible code ranks ahead of prose that repeats the words.

mod common;

use common::{compile, reindex, write};
use rhumbly_context::{Channel, ContextReport};
use tempfile::{TempDir, tempdir};

const PROSE: &str = "# Notes\n\nRedirects to another host must drop the authorization header.\n\
Retrying a failed upload should wait longer between attempts. The shopping basket total ignores the discount.\n";

fn workspace(sources: &[(&str, &str)]) -> TempDir {
    let repo = tempdir().expect("create workspace");
    for (path, source) in [
        ("CHANGELOG.md", PROSE),
        (".cursor/rules/http.mdc", PROSE),
        ("AGENTS.md", PROSE),
    ]
    .iter()
    .chain(sources)
    {
        write(repo.path(), path, source);
    }
    reindex(repo.path());
    repo
}

fn position(report: &ContextReport, path: &str) -> Option<usize> {
    report
        .items
        .iter()
        .position(|item| item.path.as_str() == path)
}

/// The expected file comes first and no prose item precedes it, while prose stays reachable.
fn assert_source_first(report: &ContextReport, expected: &str) {
    assert_eq!(
        report.items.first().map(|item| item.path.as_str()),
        Some(expected),
        "{report:#?}"
    );
    assert!(position(report, "CHANGELOG.md").is_some(), "{report:#?}");
}

#[test]
fn words_match_the_parts_of_definition_names_across_languages() {
    for (path, source, task) in [
        (
            "src/RedirectMiddleware.php",
            "<?php\nclass RedirectMiddleware\n{\n    public function withoutAuthorizationHeader($request)\n    {\n        return $request;\n    }\n}\n",
            "redirects to another host should drop the authorization header",
        ),
        (
            "upload/retry.go",
            "package upload\n\nfunc RetryDelay(attempt int) int {\n\treturn attempt * 2\n}\n",
            "retrying a failed upload should wait longer between attempts",
        ),
        (
            "cart/pricing.py",
            "def basket_total(items, discount):\n    return sum(items)\n",
            "the shopping basket total ignores the discount",
        ),
    ] {
        let repo = workspace(&[(path, source)]);
        let report = compile(repo.path(), task, 20_000);
        assert_source_first(&report, path);
        assert!(
            report.items[0]
                .evidence
                .iter()
                .any(|entry| entry.channel == Channel::Words),
            "{report:#?}"
        );
    }
}

#[test]
fn comments_and_bodies_count_toward_word_coverage() {
    let repo = workspace(&[
        ("src/a_other.ts", "export function readBody(): void {}\n"),
        (
            "src/parser.ts",
            "// Rejects a payload larger than the configured limit while streaming.\n\
             export function rawBody(limit: number): void {}\n",
        ),
    ]);
    let report = compile(
        repo.path(),
        "a request body larger than the limit should be rejected while streaming",
        20_000,
    );
    let first = report.items.first().map(|item| item.path.as_str());
    assert_eq!(first, Some("src/parser.ts"), "{report:#?}");
}

#[test]
fn a_task_about_documentation_keeps_prose_at_its_own_score() {
    let repo = workspace(&[(
        "upload/retry.go",
        "package upload\n\nfunc RetryDelay(attempt int) int {\n\treturn attempt * 2\n}\n",
    )]);
    let code = compile(repo.path(), "retrying attempts changelog", 20_000);
    let other = compile(repo.path(), "retrying attempts", 20_000);
    let score = |report: &ContextReport| {
        position(report, "CHANGELOG.md").map(|index| report.items[index].score)
    };
    assert!(score(&code) > score(&other), "{code:#?}\n{other:#?}");
}
