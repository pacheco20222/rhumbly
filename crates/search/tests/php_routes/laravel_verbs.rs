//! Laravel HTTP verbs, resource routes, handler locations, and category filtering tests.

use crate::{
    common,
    support::{LaravelCase, assert_laravel_cases, route_report},
};
use rhumbly_core::Certainty;

const VERB_ROUTES: &[u8] = br#"<?php
use Illuminate\Support\Facades\Route;
use App\Http\Controllers\MiscController;

Route::options('cors', [MiscController::class, 'cors']);
Route::any('catchall', fn () => 'any');
Route::match(['get', 'post'], 'form', [MiscController::class, 'form']);
Route::view('welcome', 'welcome');
Route::redirect('old', '/new');
Route::get($dynamicPath, fn () => 'skip');
"#;

#[test]
fn laravel_verbs_match_view_redirect_and_non_literal() {
    assert_laravel_cases(&[LaravelCase {
        name: "A4: options, any, match, view, redirect",
        files: &[("routes/web.php", VERB_ROUTES)],
        expected: vec![
            (
                "/catchall",
                Some("ANY"),
                Certainty::Inferred,
                Some("closure"),
                vec![],
            ),
            (
                "/cors",
                Some("OPTIONS"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\MiscController::cors"),
                vec![],
            ),
            (
                "/form",
                Some("GET"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\MiscController::form"),
                vec![],
            ),
            (
                "/form",
                Some("POST"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\MiscController::form"),
                vec![],
            ),
            ("/old", Some("ANY"), Certainty::Inferred, None, vec![]),
            ("/welcome", Some("GET"), Certainty::Inferred, None, vec![]),
        ],
    }]);
}

const PHOTO_RESOURCE_ROUTES: &[u8] = br#"<?php
use Illuminate\Support\Facades\Route;
use App\Http\Controllers\PhotoController;

Route::resource('photos', PhotoController::class)->only(['index', 'create', 'show']);
"#;

const POST_API_RESOURCE_ROUTES: &[u8] = br#"<?php
use Illuminate\Support\Facades\Route;
use App\Http\Controllers\PostController;

Route::apiResource('posts', PostController::class)->except(['update', 'destroy']);
"#;

#[test]
fn laravel_resource_and_api_resource_filters() {
    assert_laravel_cases(&[LaravelCase {
        name: "A4: resource with only and apiResource with except",
        files: &[
            ("routes/web.php", PHOTO_RESOURCE_ROUTES),
            ("routes/api.php", POST_API_RESOURCE_ROUTES),
        ],
        expected: vec![
            (
                "/api/posts",
                Some("GET"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\PostController::index"),
                vec![],
            ),
            (
                "/api/posts",
                Some("POST"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\PostController::store"),
                vec![],
            ),
            (
                "/api/posts/{post}",
                Some("GET"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\PostController::show"),
                vec![],
            ),
            (
                "/photos",
                Some("GET"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\PhotoController::index"),
                vec![],
            ),
            (
                "/photos/create",
                Some("GET"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\PhotoController::create"),
                vec![],
            ),
            (
                "/photos/{photo}",
                Some("GET"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\PhotoController::show"),
                vec![],
            ),
        ],
    }]);
}

#[test]
fn laravel_resource_nesting_parameters_shallow_scoped_and_certain_singulars() {
    let routes = br#"<?php
use Illuminate\Support\Facades\Route;

Route::resource('photos.comments', C::class)->only(['index', 'show']);
Route::resource('user-profiles', C::class)->only(['show']);
Route::resource('categories', C::class)->only(['index', 'create', 'store', 'show', 'edit', 'destroy']);
Route::resource('news', C::class)->only(['index', 'show']);
Route::resource('statuses', C::class)->only(['show']);
Route::resource('heroes', C::class)->only(['show']);
Route::resource('boxes', C::class)->only(['show']);
Route::resource('quizzes', C::class)->only(['show']);
Route::resource('batches', C::class)->only(['show']);
Route::resource('dishes', C::class)->only(['show']);
Route::resource('leaves', C::class)->only(['show']);
Route::resource('users', C::class)->parameters(['users' => 'account'])->only(['show']);
Route::resource('people', C::class)->parameter('people', 'person')->only(['show']);
Route::resource('posts.tags', C::class)->shallow()->only(['index', 'show']);
Route::resource('orders', C::class)->scoped(['order' => 'number'])->only(['index', 'show']);
"#;
    assert_laravel_cases(&[LaravelCase {
        name: "B2: dotted resources, hyphens, conservative singulars, parameters, shallow, scoped",
        files: &[("routes/web.php", routes)],
        expected: vec![
            (
                "/categories",
                Some("GET"),
                Certainty::Inferred,
                Some("C::index"),
                vec![],
            ),
            (
                "/categories",
                Some("POST"),
                Certainty::Inferred,
                Some("C::store"),
                vec![],
            ),
            (
                "/categories/create",
                Some("GET"),
                Certainty::Inferred,
                Some("C::create"),
                vec![],
            ),
            (
                "/news",
                Some("GET"),
                Certainty::Inferred,
                Some("C::index"),
                vec![],
            ),
            (
                "/orders",
                Some("GET"),
                Certainty::Inferred,
                Some("C::index"),
                vec![],
            ),
            (
                "/people/{person}",
                Some("GET"),
                Certainty::Inferred,
                Some("C::show"),
                vec![],
            ),
            (
                "/photos/{photo}/comments",
                Some("GET"),
                Certainty::Inferred,
                Some("C::index"),
                vec![],
            ),
            (
                "/photos/{photo}/comments/{comment}",
                Some("GET"),
                Certainty::Inferred,
                Some("C::show"),
                vec![],
            ),
            (
                "/posts/{post}/tags",
                Some("GET"),
                Certainty::Inferred,
                Some("C::index"),
                vec![],
            ),
            (
                "/tags/{tag}",
                Some("GET"),
                Certainty::Inferred,
                Some("C::show"),
                vec![],
            ),
            (
                "/user-profiles/{user_profile}",
                Some("GET"),
                Certainty::Inferred,
                Some("C::show"),
                vec![],
            ),
            (
                "/users/{account}",
                Some("GET"),
                Certainty::Inferred,
                Some("C::show"),
                vec![],
            ),
            (
                "batches",
                Some("GET"),
                Certainty::Unresolved,
                Some("C::show"),
                vec![],
            ),
            (
                "boxes",
                Some("GET"),
                Certainty::Unresolved,
                Some("C::show"),
                vec![],
            ),
            (
                "categories",
                Some("DELETE"),
                Certainty::Unresolved,
                Some("C::destroy"),
                vec![],
            ),
            (
                "categories",
                Some("GET"),
                Certainty::Unresolved,
                Some("C::edit"),
                vec![],
            ),
            (
                "categories",
                Some("GET"),
                Certainty::Unresolved,
                Some("C::show"),
                vec![],
            ),
            (
                "dishes",
                Some("GET"),
                Certainty::Unresolved,
                Some("C::show"),
                vec![],
            ),
            (
                "heroes",
                Some("GET"),
                Certainty::Unresolved,
                Some("C::show"),
                vec![],
            ),
            (
                "leaves",
                Some("GET"),
                Certainty::Unresolved,
                Some("C::show"),
                vec![],
            ),
            (
                "news",
                Some("GET"),
                Certainty::Unresolved,
                Some("C::show"),
                vec![],
            ),
            (
                "orders",
                Some("GET"),
                Certainty::Unresolved,
                Some("C::show"),
                vec![],
            ),
            (
                "quizzes",
                Some("GET"),
                Certainty::Unresolved,
                Some("C::show"),
                vec![],
            ),
            (
                "statuses",
                Some("GET"),
                Certainty::Unresolved,
                Some("C::show"),
                vec![],
            ),
        ],
    }]);
}

#[test]
fn handler_location_unique_and_category_filter_ignores_unrelated_oversized_files() {
    let controller = br#"<?php
namespace App\Http\Controllers;
class PromotionCatalogController {
    public function index() {}
}
"#;
    let routes = br#"<?php
use Illuminate\Support\Facades\Route;
use App\Http\Controllers\PromotionCatalogController;
Route::prefix('v1')->group(function () {
    Route::get('promotions', [PromotionCatalogController::class, 'index']);
});
"#;
    let big_blade = vec![b'a'; (1 << 20) + 64];
    let distractors: Vec<_> = (0..32)
        .map(|index| {
            (
                format!("app/Decoys/C{index}.php"),
                format!(
                    "<?php namespace Decoys; class C{index} {{ public function index() {{}} }}"
                ),
            )
        })
        .collect();
    let mut files: Vec<_> = distractors
        .iter()
        .map(|(path, source)| (path.as_str(), source.as_bytes()))
        .collect();
    files.extend([
        (
            "app/Http/Controllers/PromotionCatalogController.php",
            controller.as_slice(),
        ),
        ("routes/api.php", routes.as_slice()),
        ("resources/views/huge.blade.php", big_blade.as_slice()),
    ]);
    let repo = common::indexed(&files);
    let report = route_report(repo.path());
    assert!(
        report.partial_reasons.is_empty(),
        "unrelated blade file should not appear in route partial_reasons: {:?}",
        report.partial_reasons
    );
    assert_eq!(report.facts.len(), 1);
    let hit = &report.facts[0];
    assert_eq!(hit.fact.name, "/api/v1/promotions");
    assert_eq!(
        hit.fact.handler.as_deref(),
        Some("App\\Http\\Controllers\\PromotionCatalogController::index")
    );
    let json = serde_json::to_value(hit).expect("serialize hit");
    assert_eq!(
        json["handler_location"]["path"].as_str(),
        Some("app/Http/Controllers/PromotionCatalogController.php"),
        "expected unique handler_location in json: {json}"
    );
    let without_locations = rhumbly_search::application(&rhumbly_search::ApplicationRequest {
        repo: repo.path().to_owned(),
        category: Some("route".into()),
        include_handler_locations: false,
        ..Default::default()
    })
    .expect("route report without handler locations");
    assert!(without_locations.facts[0].handler_location.is_none());
}

#[test]
fn laravel_resource_limits_preserve_unresolved_facts() {
    let long_name = "items.".repeat(9_999) + "items";
    let excess_segments = "items.".repeat(16) + "items";
    let long_parameter = "x".repeat(4_097);
    let large_segment = "x".repeat(2_100);
    let bounded_parameter = "y".repeat(2_100);
    let routes = format!(
        "<?php
        Route::resource('{long_name}', C::class)->only(['show']);
        Route::resource('{excess_segments}', C::class)->only(['show']);
        Route::resource('users', C::class)->parameter('users', '{long_parameter}')->only(['show']);
        Route::resource('tags', C::class)->parameters(['tags' => '{long_parameter}'])->only(['show']);
        Route::resource('{large_segment}.tags', C::class)->parameter('{large_segment}', '{bounded_parameter}')->only(['index']);
        "
    );
    let file_prefix = "p".repeat(4_095);
    let bootstrap =
        format!("<?php Route::prefix('{file_prefix}')->group(base_path('routes/web.php'));");
    let routes = routes + "Route::resource('small', C::class)->only(['index']);";
    let repo = common::indexed(&[
        ("bootstrap/app.php", bootstrap.as_bytes()),
        ("routes/web.php", routes.as_bytes()),
    ]);
    let report = route_report(repo.path());
    assert!(report.truncated);
    assert_eq!(report.facts.len(), 6);
    assert!(report.facts.iter().all(|hit| {
        hit.fact.certainty == Certainty::Unresolved && hit.fact.name.len() <= 4_096
    }));
    assert!(
        report
            .facts
            .iter()
            .any(|hit| hit.fact.name == long_name[..4_096])
    );
}

#[test]
fn laravel_singletons_and_literal_parameter_normalization() {
    assert_laravel_cases(&[LaravelCase {
        name: "B2: singleton URLs and hyphens in named parameters",
        files: &[(
            "routes/web.php",
            br#"<?php
Route::singleton('profile', C::class)->only(['show']);
Route::apiSingleton('photos.profile', C::class)->only(['update']);
Route::resource('users', C::class)->parameter('users', 'user-id')->only(['show']);
Route::resource('users', C::class)->singleton()->only(['index', 'show']);
"#,
        )],
        expected: vec![
            (
                "/photos/{photo}/profile",
                Some("PATCH"),
                Certainty::Inferred,
                Some("C::update"),
                vec![],
            ),
            (
                "/photos/{photo}/profile",
                Some("PUT"),
                Certainty::Inferred,
                Some("C::update"),
                vec![],
            ),
            (
                "/profile",
                Some("GET"),
                Certainty::Inferred,
                Some("C::show"),
                vec![],
            ),
            (
                "/users",
                Some("GET"),
                Certainty::Inferred,
                Some("C::index"),
                vec![],
            ),
            (
                "/users/{user_id}",
                Some("GET"),
                Certainty::Inferred,
                Some("C::show"),
                vec![],
            ),
            (
                "users",
                Some("GET"),
                Certainty::Unresolved,
                Some("C::show"),
                vec![],
            ),
        ],
    }]);
}
