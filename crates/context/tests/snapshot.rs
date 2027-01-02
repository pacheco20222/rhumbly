#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

mod common;

use common::{compile, fixture, reindex, request, write};
use rhumbly_context::{ContextError, ExpandRequest, expand};
use rhumbly_core::Freshness;

fn expand_request(handle: &str) -> ExpandRequest {
    ExpandRequest {
        handle: handle.to_owned(),
        budget_bytes: 8_000,
    }
}

#[test]
fn stale_files_are_excluded_and_strict_refuses() {
    let repo = fixture();
    write(
        repo.path(),
        "src/worker.rs",
        "pub fn spawn_worker() { changed(); }\n",
    );

    let report = compile(repo.path(), "Repository.Refresh spawn_worker", 20_000);
    assert_eq!(report.freshness, Freshness::Stale);
    assert!(report.partial_reasons.contains(&"stale_files"));
    assert!(report.skipped.stale_files >= 1);
    assert!(
        report
            .items
            .iter()
            .all(|item| item.path.as_str() != "src/worker.rs")
    );
    assert!(
        report
            .items
            .iter()
            .any(|item| item.path.as_str() == "src/Repository.cs")
    );

    let mut strict = request("Repository.Refresh spawn_worker", 20_000);
    strict.strict = true;
    let error = rhumbly_context::compile(repo.path(), &strict).expect_err("strict refuses");
    assert!(
        matches!(
            error,
            ContextError::Stale(_) | ContextError::Search(rhumbly_search::SearchError::Stale(_))
        ),
        "{error}"
    );
}

#[test]
fn a_new_generation_invalidates_handles() {
    let repo = fixture();
    let report = compile(repo.path(), "Repository.Refresh", 20_000);
    let handle = report
        .items
        .first()
        .expect("item")
        .handle
        .clone()
        .expect("handle");
    expand(repo.path(), &expand_request(&handle)).expect("expands while current");

    write(repo.path(), "src/extra.rs", "pub fn extra() {}\n");
    reindex(repo.path());
    let error = expand(repo.path(), &expand_request(&handle)).expect_err("generation changed");
    assert!(matches!(error, ContextError::HandleInvalidated(_)));
    assert_eq!(
        error.to_string(),
        "handle invalidated: generation changed; rerun rhumbly context"
    );
}

#[test]
fn a_file_edited_after_indexing_cannot_be_expanded() {
    let repo = fixture();
    let report = compile(repo.path(), "Repository.Refresh", 20_000);
    let handle = report
        .items
        .first()
        .expect("item")
        .handle
        .clone()
        .expect("handle");
    write(repo.path(), "src/Repository.cs", "// edited\n");
    let error = expand(repo.path(), &expand_request(&handle)).expect_err("file changed");
    assert!(
        matches!(error, ContextError::HandleInvalidated(_)),
        "{error}"
    );
}

#[test]
fn malformed_and_oversized_handles_are_rejected() {
    let repo = fixture();
    for handle in [
        "",
        "ah1.",
        "ah2.AAAA",
        "ah1.!!!!",
        "not a handle",
        "ah1.QQ==",
    ] {
        let error = expand(repo.path(), &expand_request(handle)).expect_err(handle);
        assert!(
            matches!(error, ContextError::MalformedHandle(_)),
            "{handle}: {error}"
        );
    }
    let oversized = format!("ah1.{}", "A".repeat(rhumbly_context::MAX_HANDLE_BYTES));
    assert!(matches!(
        expand(repo.path(), &expand_request(&oversized)),
        Err(ContextError::MalformedHandle(_))
    ));
}

#[test]
fn task_and_bound_validation_is_explicit() {
    let repo = fixture();
    let go = |task: &str| rhumbly_context::compile(repo.path(), &request(task, 1_000)).map(|_| ());
    assert!(matches!(go("   "), Err(ContextError::EmptyTask)));
    assert!(matches!(
        go(&"a ".repeat(3_000)),
        Err(ContextError::TaskTooLong)
    ));
    assert!(matches!(go("fix it when"), Err(ContextError::NoTerms)));
    let mut zero = request("Repository.Refresh", 0);
    assert!(matches!(
        rhumbly_context::compile(repo.path(), &zero),
        Err(ContextError::BudgetOutOfRange)
    ));
    zero.budget_bytes = 100;
    zero.limit = 0;
    assert!(matches!(
        rhumbly_context::compile(repo.path(), &zero),
        Err(ContextError::LimitOutOfRange)
    ));
}

#[test]
fn missing_extractions_make_the_snapshot_partial_and_strict_refuses() {
    let repo = tempfile::tempdir().expect("workspace");
    write(repo.path(), "src/worker.rs", "pub fn spawn_worker() {}\n");
    let limits = rhumbly_index::IndexLimits {
        extraction_deadline: std::time::Duration::ZERO,
        ..rhumbly_index::IndexLimits::default()
    };
    rhumbly_index::index_with_limits(repo.path(), &limits).expect("index without extraction");

    let report = compile(repo.path(), "spawn_worker", 20_000);
    assert!(report.partial_reasons.contains(&"missing_extractions"));
    let mut strict = request("spawn_worker", 20_000);
    strict.strict = true;
    assert!(rhumbly_context::compile(repo.path(), &strict).is_err());
}
