//! Regressions for Laravel provider callbacks and include scope.

use crate::{
    common,
    support::{route_report, route_rows},
};
use rhumbly_core::Certainty::{Explicit, Inferred, Unresolved};

const BOOTSTRAP: &[u8] = br"<?php return Application::configure()
    ->withRouting(web: base_path('routes/web.php'), api: base_path('routes/api.php'), health: '/up')
    ->create();";

#[test]
fn laravel_grouped_provider_entries_do_not_claim_unprefixed_routes() {
    for (entry, helper, callback) in [
        (
            "map",
            "mapWebRoutes",
            "Route::group(['prefix' => 'tenant'], function () { $this->MAPWEBROUTES(); });",
        ),
        (
            "map",
            "boot",
            "Route::prefix('tenant')->group(fn () => $this->boot());",
        ),
        (
            "boot",
            "mapWebRoutes",
            "$mount = fn () => $this->mapWebRoutes();",
        ),
        (
            "map",
            "mapWebRoutes",
            "Route::prefix('tenant')->group(fn () => $this->registerWebRoutes());",
        ),
    ] {
        let provider = format!(
            "<?php use Illuminate\\Support\\Facades\\Route;
            class RouteServiceProvider {{
                public function {entry}() {{ {callback} }}
                private function registerWebRoutes() {{ $this->mapWebRoutes(); }}
                protected function {helper}() {{
                    Route::middleware('web')->group(base_path('routes/web.php'));
                }}
            }}"
        );
        let repo = common::indexed(&[
            (
                "app/Providers/RouteServiceProvider.php",
                provider.as_bytes(),
            ),
            ("routes/web.php", b"<?php Route::get('/home', 'H@i');"),
        ]);
        let report = route_report(repo.path());
        assert_eq!(
            route_rows(&report),
            vec![("/home", Some("GET"), Unresolved)],
            "{callback}"
        );
    }
}

#[test]
fn laravel_non_group_includes_preserve_bootstrap_claims() {
    let web = "<?php Route::get('/home', 'H@i');
        Route::prefix('admin')->group(fn () => Route::get('/users', 'H@i'));";
    for (provider, extra_web) in [
        (
            "foreach (glob(app_path('Helpers/*.php')) as $f) { require_once $f; }",
            "",
        ),
        ("include app_path('x.php');", ""),
        (
            "",
            "foreach (glob(__DIR__.'/web/*.php') as $file) { require $file; }",
        ),
        ("", "$c = require config_path('tenancy.php');"),
        (
            "",
            "$collection->group(fn () => require config_path('tenancy.php'));",
        ),
        ("", "$c = require __DIR__.'/../config/tenancy.php';"),
    ] {
        let provider = format!(
            "<?php class AppServiceProvider {{ public function register() {{ {provider} }} }}"
        );
        let web = format!("{web} {extra_web}");
        let repo = common::indexed(&[
            ("bootstrap/app.php", BOOTSTRAP),
            ("app/Providers/AppServiceProvider.php", provider.as_bytes()),
            ("routes/web.php", web.as_bytes()),
            ("routes/api.php", b"<?php Route::get('/things', 'H@i');"),
        ]);
        assert_eq!(
            route_rows(&route_report(repo.path())),
            vec![
                ("/admin/users", Some("GET"), Inferred),
                ("/api/things", Some("GET"), Inferred),
                ("/home", Some("GET"), Inferred),
                ("/up", Some("GET"), Explicit),
            ],
            "{provider} {extra_web}"
        );
    }
}

#[test]
fn laravel_provider_helper_include_preserves_default_route() {
    let repo = common::indexed(&[
        (
            "app/Providers/AppServiceProvider.php",
            br"<?php class AppServiceProvider {
            public function register() { require_once __DIR__.'/../helpers.php'; }
        }",
        ),
        ("routes/web.php", b"<?php Route::get('/home', 'H@i');"),
    ]);
    assert_eq!(
        route_rows(&route_report(repo.path())),
        vec![("/home", Some("GET"), Inferred)]
    );
}

#[test]
fn laravel_route_file_include_targets_stay_unresolved() {
    for include in [
        "require __DIR__.'/web/admin.php';",
        "foreach (glob(__DIR__.'/web/*.php') as $file) { require $file; }",
    ] {
        let web = format!("<?php Route::get('/home', 'H@i'); {include}");
        let repo = common::indexed(&[
            ("bootstrap/app.php", BOOTSTRAP),
            (
                "app/Providers/RouteServiceProvider.php",
                br"<?php class RouteServiceProvider {
                public function boot() {
                    Route::prefix('admin')->group(base_path('routes/web/admin.php'));
                }
            }",
            ),
            ("routes/web.php", web.as_bytes()),
            ("routes/api.php", b"<?php Route::get('/things', 'H@i');"),
            (
                "routes/web/admin.php",
                b"<?php Route::get('/users', 'H@i');",
            ),
        ]);
        assert_eq!(
            route_rows(&route_report(repo.path())),
            vec![
                ("/api/things", Some("GET"), Inferred),
                ("/home", Some("GET"), Inferred),
                ("/up", Some("GET"), Explicit),
                ("/users", Some("GET"), Unresolved),
            ],
            "{include}"
        );
    }
}

#[test]
fn laravel_variable_group_callback_records_partial_coverage() {
    let repo = common::indexed(&[
        ("bootstrap/app.php", BOOTSTRAP),
        (
            "routes/web.php",
            b"<?php Route::prefix('x')->group($callback); Route::get('/home', 'H@i');",
        ),
        ("routes/api.php", b"<?php Route::get('/things', 'H@i');"),
    ]);
    let report = route_report(repo.path());
    assert!(!report.partial_reasons.is_empty());
    assert_eq!(
        route_rows(&report),
        vec![
            ("/home", Some("GET"), Unresolved),
            ("/things", Some("GET"), Unresolved),
            ("/up", Some("GET"), Explicit),
        ]
    );
}

#[test]
fn laravel_routes_callback_keeps_the_claims_of_map_methods() {
    let provider = "<?php use Illuminate\\Support\\Facades\\Route;
        class RouteServiceProvider {
            public function boot() {
                $this->routes(function () { $this->mapApiRoutes(); $this->mapWebRoutes(); });
            }
            protected function mapApiRoutes() {
                Route::prefix('api')->group(base_path('routes/api.php'));
            }
            protected function mapWebRoutes() {
                Route::middleware('web')->group(base_path('routes/web.php'));
            }
        }";
    let repo = common::indexed(&[
        (
            "app/Providers/RouteServiceProvider.php",
            provider.as_bytes(),
        ),
        ("routes/web.php", b"<?php Route::get('/home', 'H@i');"),
        ("routes/api.php", b"<?php Route::get('/things', 'T@i');"),
    ]);
    let report = route_report(repo.path());
    assert_eq!(
        route_rows(&report),
        vec![
            ("/api/things", Some("GET"), Inferred),
            ("/home", Some("GET"), Inferred),
        ]
    );
}
