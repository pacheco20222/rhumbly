//! Laravel registrations that must leave a partial-coverage trace.

use crate::{common, support::route_report};

fn assert_partial(declaration: &str) {
    let source = format!("<?php {declaration} Route::get('/known', 'X@show');");
    let repo = common::indexed(&[("routes/web.php", source.as_bytes())]);
    let report = route_report(repo.path());
    assert!(
        report.truncated && !report.partial_reasons.is_empty(),
        "{declaration}"
    );
    assert_eq!(report.facts.len(), 1, "{declaration}");
    assert_eq!(report.facts[0].fact.name, "/known");
}

#[test]
fn laravel_unsupported_registrations_make_coverage_partial() {
    for declaration in [
        "Route::resources(['posts' => X::class]);",
        "Route::apiResources(['posts' => X::class]);",
        "Route::fallback('X@missing');",
        "Route::middleware('web')->fallback('X@missing');",
        "Route::resource($name, X::class);",
        "Route::match($verbs, '/x', 'X@show');",
    ] {
        assert_partial(declaration);
    }
}

#[test]
fn laravel_dynamic_paths_make_coverage_partial() {
    for declaration in [
        "Route::get('/users/'.$id, 'X@show');",
        "Route::get(self::PATH, 'X@show');",
        "Route::post($uri, 'X@show');",
    ] {
        assert_partial(declaration);
    }
}
