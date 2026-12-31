//! Cross-file Laravel routing claims: nested groups, require/include, loaders, app roots, and `using:`.

use crate::support::{LaravelCase, assert_laravel_cases};
use rhumbly_core::Certainty;

#[test]
fn laravel_nested_file_claims_require_and_basepath_loaders() {
    assert_laravel_cases(&[
        LaravelCase {
            name: "B3: require base_path inside group closure",
            files: &[
                (
                    "app/Providers/RouteServiceProvider.php",
                    br#"<?php
use Illuminate\Support\Facades\Route;
class RouteServiceProvider {
    public function map() {
        Route::group(['prefix' => 'api/v1', 'middleware' => 'api'], function ($router) {
            require base_path('routes/api.php');
        });
    }
}
"#,
                ),
                ("routes/api.php", b"<?php\nRoute::get('p', 'X@p');\n"),
                (
                    "routes/web.php",
                    b"<?php\nRoute::get('unclaimed', 'X@u');\n",
                ),
            ],
            expected: vec![
                (
                    "/api/v1/p",
                    Some("GET"),
                    Certainty::Inferred,
                    Some("X::p"),
                    vec!["api"],
                ),
                (
                    "unclaimed",
                    Some("GET"),
                    Certainty::Unresolved,
                    Some("X::u"),
                    vec![],
                ),
            ],
        },
        LaravelCase {
            name: "B3: nested group around group(base_path(...)) and __DIR__ include",
            files: &[
                (
                    "app/Providers/RouteServiceProvider.php",
                    br#"<?php
use Illuminate\Support\Facades\Route;
class RouteServiceProvider {
    public function boot() {
        $this->routes(function () {
            Route::prefix('v1')->group(function () {
                Route::prefix('admin')->group(base_path('routes/admin.php'));
                Route::middleware('web')->group(function () {
                    include __DIR__ . '/../../routes/web.php';
                });
            });
        });
    }
}
"#,
                ),
                ("routes/admin.php", b"<?php\nRoute::get('p', 'X@p');\n"),
                ("routes/web.php", b"<?php\nRoute::get('home', 'X@h');\n"),
            ],
            expected: vec![
                (
                    "/v1/admin/p",
                    Some("GET"),
                    Certainty::Inferred,
                    Some("X::p"),
                    vec![],
                ),
                (
                    "/v1/home",
                    Some("GET"),
                    Certainty::Inferred,
                    Some("X::h"),
                    vec!["web"],
                ),
            ],
        },
        LaravelCase {
            name: "B3: $this->app->basePath and app()->basePath loaders",
            files: &[
                (
                    "app/Providers/RouteServiceProvider.php",
                    br#"<?php
use Illuminate\Support\Facades\Route;
class RouteServiceProvider {
    public function boot() {
        Route::prefix('api/v2')->group($this->app->basePath('routes/api.php'));
        Route::prefix('site')->group(app()->basePath('routes/web.php'));
    }
}
"#,
                ),
                ("routes/api.php", b"<?php\nRoute::get('p', 'X@p');\n"),
                ("routes/web.php", b"<?php\nRoute::get('w', 'X@w');\n"),
            ],
            expected: vec![
                (
                    "/api/v2/p",
                    Some("GET"),
                    Certainty::Inferred,
                    Some("X::p"),
                    vec![],
                ),
                (
                    "/site/w",
                    Some("GET"),
                    Certainty::Inferred,
                    Some("X::w"),
                    vec![],
                ),
            ],
        },
    ]);
}

#[test]
fn laravel_monorepo_roots_unknown_loaders_variable_attrs_and_using() {
    assert_laravel_cases(&[
        LaravelCase {
            name: "B3: monorepo sub/app base_path resolves under sub/, leaving root defaults intact",
            files: &[
                ("routes/api.php", b"<?php\nRoute::get('root', 'X@p');\n"),
                ("sub/routes/api.php", b"<?php\nRoute::get('child', 'Y@p');\n"),
                (
                    "sub/app/Providers/RouteServiceProvider.php",
                    br#"<?php
use Illuminate\Support\Facades\Route;
class RouteServiceProvider {
    public function boot() {
        Route::prefix('other')->group(base_path('routes/api.php'));
    }
}
"#,
                ),
            ],
            expected: vec![
                (
                    "/api/root",
                    Some("GET"),
                    Certainty::Inferred,
                    Some("X::p"),
                    vec![],
                ),
                (
                    "/other/child",
                    Some("GET"),
                    Certainty::Inferred,
                    Some("Y::p"),
                    vec![],
                ),
            ],
        },
        LaravelCase {
            name: "B3: non-literal group attributes on file claim make routes unresolved and disable defaults",
            files: &[
                (
                    "app/Providers/RouteServiceProvider.php",
                    br#"<?php
use Illuminate\Support\Facades\Route;
class RouteServiceProvider {
    public function boot() {
        Route::group($this->opts(), base_path('routes/api.php'));
    }
}
"#,
                ),
                (
                    "routes/api.php",
                    b"<?php\nRoute::prefix('v1')->group(function () { Route::get('p', 'X@p'); });\n",
                ),
                ("routes/web.php", b"<?php\nRoute::get('w', 'X@w');\n"),
            ],
            expected: vec![
                ("p", Some("GET"), Certainty::Unresolved, Some("X::p"), vec![]),
                ("w", Some("GET"), Certainty::Unresolved, Some("X::w"), vec![]),
            ],
        },
        LaravelCase {
            name: "B3: unknown loader disables defaults and marks file unresolved",
            files: &[
                (
                    "app/Providers/RouteServiceProvider.php",
                    br#"<?php
use Illuminate\Support\Facades\Route;
class RouteServiceProvider {
    public function boot() {
        Route::prefix('v1')->group(custom_path('routes/api.php'));
    }
}
"#,
                ),
                ("routes/api.php", b"<?php\nRoute::get('p', 'X@p');\n"),
                ("routes/web.php", b"<?php\nRoute::get('w', 'X@w');\n"),
            ],
            expected: vec![
                ("p", Some("GET"), Certainty::Unresolved, Some("X::p"), vec![]),
                ("w", Some("GET"), Certainty::Unresolved, Some("X::w"), vec![]),
            ],
        },
        LaravelCase {
            name: "N4: withRouting(using: ...) is not read and leaves route files unresolved",
            files: &[
                (
                    "bootstrap/app.php",
                    br#"<?php
return Application::configure(basePath: dirname(__DIR__))
    ->withRouting(
        using: function () {
            Route::prefix('custom')->group(base_path('routes/web.php'));
        },
    )
    ->create();
"#,
                ),
                ("routes/web.php", b"<?php\nRoute::get('home', 'X@h');\n"),
                ("routes/api.php", b"<?php\nRoute::get('ping', 'X@p');\n"),
            ],
            expected: vec![
                ("home", Some("GET"), Certainty::Unresolved, Some("X::h"), vec![]),
                ("ping", Some("GET"), Certainty::Unresolved, Some("X::p"), vec![]),
            ],
        },
    ]);
}

#[test]
fn laravel_provider_load_routes_from_keeps_its_group_prefix() {
    assert_laravel_cases(&[LaravelCase {
        name: "provider loadRoutesFrom inside a group",
        files: &[
            (
                "app/Providers/BlogProvider.php",
                br#"<?php
class BlogProvider {
    public function boot() {
        Route::prefix('blog')->group(function () {
            $this->loadRoutesFrom(__DIR__.'/../../packages/blog/routes/web.php');
        });
    }
}
"#,
            ),
            (
                "packages/blog/routes/web.php",
                b"<?php Route::get('/posts', 'Blog@index');",
            ),
        ],
        expected: vec![(
            "/blog/posts",
            Some("GET"),
            Certainty::Inferred,
            Some("Blog::index"),
            vec![],
        )],
    }]);
}

#[test]
fn laravel_route_file_claim_cannot_leave_the_target_at_its_default() {
    assert_laravel_cases(&[LaravelCase {
        name: "a route file loads another route file under a prefix",
        files: &[
            (
                "site/routes/web.php",
                b"<?php Route::prefix('v2')->group(base_path('routes/api.php'));",
            ),
            (
                "site/routes/api.php",
                b"<?php Route::get('/posts', 'Blog@index');",
            ),
        ],
        expected: vec![(
            "/posts",
            Some("GET"),
            Certainty::Unresolved,
            Some("Blog::index"),
            vec![],
        )],
    }]);
}

#[test]
fn laravel_named_functions_and_methods_keep_their_own_literal() {
    assert_laravel_cases(&[LaravelCase {
        name: "named callbacks called inside a group",
        files: &[(
            "routes/web.php",
            br#"<?php
function registerRoutes() { Route::get('/function', 'X@show'); }
class Routes {
    public static function register() { Route::get('/method', 'X@show'); }
}
Route::prefix('v2')->group(function () { registerRoutes(); Routes::register(); });
"#,
        )],
        expected: vec![
            (
                "/function",
                Some("GET"),
                Certainty::Unresolved,
                Some("X::show"),
                vec![],
            ),
            (
                "/method",
                Some("GET"),
                Certainty::Unresolved,
                Some("X::show"),
                vec![],
            ),
        ],
    }]);
}

#[test]
fn laravel_oversized_provider_invalidates_file_claims() {
    let oversized = format!("<?php /* {} */", "x".repeat(1 << 20));
    let repo = crate::common::indexed(&[
        (
            "bootstrap/app.php",
            b"<?php Application::configure()->withRouting(web: base_path('routes/web.php'));",
        ),
        ("app/Providers/LargeProvider.php", oversized.as_bytes()),
        (
            "routes/web.php",
            b"<?php Route::get('posts', 'Blog@index');",
        ),
    ]);
    let report = crate::support::route_report(repo.path());
    assert_eq!(
        crate::support::route_rows(&report),
        vec![("posts", Some("GET"), Certainty::Unresolved)]
    );
    assert!(!report.partial_reasons.is_empty());
}

#[test]
fn laravel_bootstrap_inside_a_named_callback_keeps_routes_unresolved() {
    assert_laravel_cases(&[LaravelCase {
        name: "withRouting called inside a named callback",
        files: &[
            (
                "bootstrap/app.php",
                br#"<?php
function mountApplication() {
    Application::configure()->withRouting(api: base_path('routes/api.php'), health: '/health');
}
Route::prefix('v2')->group(fn () => mountApplication());
"#,
            ),
            (
                "routes/api.php",
                b"<?php Route::get('/posts', 'Blog@index');",
            ),
        ],
        expected: vec![
            ("/health", Some("GET"), Certainty::Unresolved, None, vec![]),
            (
                "/posts",
                Some("GET"),
                Certainty::Unresolved,
                Some("Blog::index"),
                vec![],
            ),
        ],
    }]);
}
