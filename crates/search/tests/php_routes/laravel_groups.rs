//! Laravel route group chains, nested array groups, controllers, middleware, and negative cases.

use crate::support::{LaravelCase, assert_laravel_cases};
use rhumbly_core::Certainty;

const BOOTSTRAP_APP: &[u8] = br#"<?php
return Application::configure(basePath: dirname(__DIR__))
    ->withRouting(
        api: __DIR__.'/../routes/api.php',
        web: __DIR__.'/../routes/web.php',
        health: '/up',
        then: function () {
            Route::get('/hook', fn () => 'ok');
        },
    )
    ->create();
"#;

const API_GROUP_ROUTES: &[u8] = br#"<?php
use Illuminate\Support\Facades\Route;
use App\Http\Controllers\PromotionCatalogController;
use App\Http\Controllers\HealthController;
use App\Http\Controllers\OrderController;
use App\Http\Controllers\ItemController;

Route::middleware('auth:sanctum')->prefix('v1')->name('api.')->group(function () {
    Route::get('promotions', [PromotionCatalogController::class, 'index'])->middleware(['throttle:60,1']);
    Route::post('ping', HealthController::class);
    Route::get('orders/{id}', 'OrderController@show');
    Route::group(['prefix' => 'nested', 'middleware' => ['verified', 'can:view']], function () {
        Route::controller(ItemController::class)->group(function () {
            Route::get('items', 'list')->middleware('cache');
        });
    });
});
"#;

const WEB_HOME_ROUTE: &[u8] = br#"<?php
use Illuminate\Support\Facades\Route;
Route::get('home', function () { return 'hi'; });
"#;

#[test]
fn laravel_groups_chains_controllers_handlers_and_middleware() {
    assert_laravel_cases(&[LaravelCase {
        name: "A1+A5: groups, chains in any order, array group, nested, controller, handlers & middleware",
        files: &[
            ("bootstrap/app.php", BOOTSTRAP_APP),
            ("routes/api.php", API_GROUP_ROUTES),
            ("routes/web.php", WEB_HOME_ROUTE),
        ],
        expected: vec![
            (
                "/api/v1/nested/items",
                Some("GET"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\ItemController::list"),
                vec!["auth:sanctum", "verified", "can:view", "cache"],
            ),
            (
                "/api/v1/orders/{id}",
                Some("GET"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\OrderController::show"),
                vec!["auth:sanctum"],
            ),
            (
                "/api/v1/ping",
                Some("POST"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\HealthController"),
                vec!["auth:sanctum"],
            ),
            (
                "/api/v1/promotions",
                Some("GET"),
                Certainty::Inferred,
                Some("App\\Http\\Controllers\\PromotionCatalogController::index"),
                vec!["auth:sanctum", "throttle:60,1"],
            ),
            (
                "/home",
                Some("GET"),
                Certainty::Inferred,
                Some("closure"),
                vec![],
            ),
            (
                "/hook",
                Some("GET"),
                Certainty::Explicit,
                Some("closure"),
                vec![],
            ),
            ("/up", Some("GET"), Certainty::Explicit, None, vec![]),
        ],
    }]);
}

#[test]
fn laravel_variable_prefix_foreign_route_import_and_comments() {
    assert_laravel_cases(&[LaravelCase {
        name: "A1 negative: variable prefix, foreign Route import, comment",
        files: &[
            (
                "routes/web.php",
                br#"<?php
use Illuminate\Support\Facades\Route;
Route::prefix($ver)->group(function () {
    Route::get('items', fn () => 1);
});
// Route::get('commented', fn () => 1);
"#,
            ),
            (
                "app/Other.php",
                br#"<?php
use Other\Route;
Route::get('/ignored', fn () => 1);
"#,
            ),
        ],
        expected: vec![(
            "items",
            Some("GET"),
            Certainty::Unresolved,
            Some("closure"),
            vec![],
        )],
    }]);
}

#[test]
fn deeply_nested_arrays_100k_levels_do_not_overflow_stack() {
    let _fixture = crate::support::LARGE_PHP_FIXTURE
        .lock()
        .expect("fixture lock");
    let depth = 100_000;
    let open = "[".repeat(depth);
    let close = "]".repeat(depth);
    let web = format!(
        "<?php\nuse Illuminate\\Support\\Facades\\Route;\nRoute::middleware({open}'a'{close})->group(function () {{ Route::get('in', 'X@y'); }});\n"
    );
    let provider = format!(
        "<?php\nuse Illuminate\\Support\\Facades\\Route;\nclass AppServiceProvider {{ function boot() {{ Route::prefix('v1')->group(base_path('routes/claimed.php')); $x = {open}{close}; }} }}\n"
    );
    let panel = format!(
        "<?php\nuse Filament\\PanelProvider;\nclass DeepPanelProvider extends PanelProvider {{ function panel($p) {{ $x = {open}{close}; return $p->path('adm'); }} }}\n"
    );
    let yii = format!(
        "<?php\nclass DeepController extends CController {{ public function actions() {{ $x = {open}{close}; return ['ping' => 'PingAction']; }} }}\n"
    );
    let repo = crate::common::indexed(&[
        ("bootstrap/app.php", b"<?php Route::get('ok', 'X@y');"),
        ("routes/web.php", web.as_bytes()),
        ("app/Providers/AppServiceProvider.php", provider.as_bytes()),
        ("app/Providers/DeepPanelProvider.php", panel.as_bytes()),
        ("protected/controllers/DeepController.php", yii.as_bytes()),
    ]);
    let report = crate::support::route_report(repo.path());
    assert!(
        report.truncated,
        "expected extraction limit truncation on 100k depth"
    );
    assert!(
        report
            .partial_reasons
            .iter()
            .any(|reason| reason.reason == "extraction limit"),
        "expected extraction limit reason, got {:?}",
        report.partial_reasons
    );
    let names: Vec<&str> = report
        .facts
        .iter()
        .map(|hit| hit.fact.name.as_str())
        .collect();
    assert!(names.contains(&"/ok"), "expected /ok route in {names:?}");
}

#[test]
fn laravel_prefix_with_slash_route_trims_trailing_slash() {
    assert_laravel_cases(&[LaravelCase {
        name: "N3: prefix('admin') with get('/') is /admin, root stays /",
        files: &[
            (
                "routes/web.php",
                br#"<?php
use Illuminate\Support\Facades\Route;
Route::get('/', 'X@home');
Route::prefix('admin')->group(function () {
    Route::get('/', 'X@p');
    Route::get('/users/', 'X@u');
});
"#,
            ),
            ("routes/api.php", b"<?php\nRoute::get('/', 'X@apiRoot');\n"),
        ],
        expected: vec![
            (
                "/",
                Some("GET"),
                Certainty::Inferred,
                Some("X::home"),
                vec![],
            ),
            (
                "/admin",
                Some("GET"),
                Certainty::Inferred,
                Some("X::p"),
                vec![],
            ),
            (
                "/admin/users",
                Some("GET"),
                Certainty::Inferred,
                Some("X::u"),
                vec![],
            ),
            (
                "/api",
                Some("GET"),
                Certainty::Inferred,
                Some("X::apiRoot"),
                vec![],
            ),
        ],
    }]);
}

#[test]
fn laravel_group_chain_and_opaque_wrappers() {
    assert_laravel_cases(&[LaravelCase {
        name: "B4: trailing modifiers and unknown enclosing calls",
        files: &[
            (
                "site/routes/web.php",
                br#"<?php
Route::prefix('admin')->group(function () {
    Route::get('users', 'X@m');
})->where('id', '[0-9]+')->name('admin.')->middleware('web');
Route::get('index', 'X@m')->prefix('admin');
"#,
            ),
            (
                "routes/web.php",
                br#"<?php
Route::group($attributes, function () { Route::get('/dynamic', 'X@m'); });
$callback = function () { Route::get('/assigned', 'X@m'); };
Route::group(['prefix' => 'unused'], $callback);
$router->group(function () { Route::get('/router', 'X@m'); });
$this->unknown(fn () => Route::get('/wrapped', 'X@m'));
Route::custom($opaque)->group(fn () => Route::get('/custom', 'X@m'));
Route::unknown(fn () => Route::get('/unknown', 'X@m'));
Route::middleware($dynamic)->group(fn () => Route::get('/middleware', 'X@m'));
"#,
            ),
        ],
        expected: vec![
            (
                "/admin/index",
                Some("GET"),
                Certainty::Inferred,
                Some("X::m"),
                vec![],
            ),
            (
                "/admin/users",
                Some("GET"),
                Certainty::Inferred,
                Some("X::m"),
                vec!["web"],
            ),
            (
                "/assigned",
                Some("GET"),
                Certainty::Unresolved,
                Some("X::m"),
                vec![],
            ),
            (
                "/custom",
                Some("GET"),
                Certainty::Unresolved,
                Some("X::m"),
                vec![],
            ),
            (
                "/dynamic",
                Some("GET"),
                Certainty::Unresolved,
                Some("X::m"),
                vec![],
            ),
            (
                "/middleware",
                Some("GET"),
                Certainty::Unresolved,
                Some("X::m"),
                vec![],
            ),
            (
                "/router",
                Some("GET"),
                Certainty::Unresolved,
                Some("X::m"),
                vec![],
            ),
            (
                "/unknown",
                Some("GET"),
                Certainty::Unresolved,
                Some("X::m"),
                vec![],
            ),
            (
                "/wrapped",
                Some("GET"),
                Certainty::Unresolved,
                Some("X::m"),
                vec![],
            ),
        ],
    }]);
}

#[test]
fn laravel_fluent_registrar_verbs() {
    assert_laravel_cases(&[LaravelCase {
        name: "B5: modifier-led verbs",
        files: &[(
            "routes/api.php",
            br#"<?php
Route::middleware('auth:sanctum')->get('/user', 'X@m');
Route::prefix('admin')->get('users', 'X@m');
Route::domain('app.example')->post('items', 'X@m');
Route::name('health')->get('ping', 'X@m');
Route::controller(X::class)->get('a', 'm');
Route::prefix($dynamic)->get('/dynamic', 'X@m');
"#,
        )],
        expected: vec![
            (
                "/api/a",
                Some("GET"),
                Certainty::Inferred,
                Some("X::m"),
                vec![],
            ),
            (
                "/api/admin/users",
                Some("GET"),
                Certainty::Inferred,
                Some("X::m"),
                vec![],
            ),
            (
                "/api/items",
                Some("POST"),
                Certainty::Inferred,
                Some("X::m"),
                vec![],
            ),
            (
                "/api/ping",
                Some("GET"),
                Certainty::Inferred,
                Some("X::m"),
                vec![],
            ),
            (
                "/api/user",
                Some("GET"),
                Certainty::Inferred,
                Some("X::m"),
                vec!["auth:sanctum"],
            ),
            (
                "/dynamic",
                Some("GET"),
                Certainty::Unresolved,
                Some("X::m"),
                vec![],
            ),
        ],
    }]);
}

#[test]
fn laravel_namespace_only_prefixes_relative_string_handlers() {
    assert_laravel_cases(&[LaravelCase {
        name: "N2: file and local namespace groups apply only to relative legacy handlers",
        files: &[
            (
                "app/Providers/RouteServiceProvider.php",
                br"<?php Route::namespace('Legacy')->group(base_path('routes/web.php'));",
            ),
            (
                "routes/web.php",
                br#"<?php
use App\TypedController as Typed;
Route::group(['namespace' => 'Admin'], function () {
    Route::get('legacy', 'Users@index');
    Route::get('typed', [Typed::class, 'index']);
    Route::get('string-array', ['Users', 'index']);
    Route::get('string-class', 'Users');
});
Route::namespace('Staff')->get('staff', 'Users@index');
Route::get('invokable', Typed::class);
Route::get('absolute', '\Other\Users@index');
"#,
            ),
        ],
        expected: vec![
            (
                "/absolute",
                Some("GET"),
                Certainty::Inferred,
                Some("Other\\Users::index"),
                vec![],
            ),
            (
                "/invokable",
                Some("GET"),
                Certainty::Inferred,
                Some("App\\TypedController"),
                vec![],
            ),
            (
                "/legacy",
                Some("GET"),
                Certainty::Inferred,
                Some("Legacy\\Admin\\Users::index"),
                vec![],
            ),
            (
                "/staff",
                Some("GET"),
                Certainty::Inferred,
                Some("Legacy\\Staff\\Users::index"),
                vec![],
            ),
            (
                "/string-array",
                Some("GET"),
                Certainty::Inferred,
                Some("Legacy\\Admin\\Users::index"),
                vec![],
            ),
            (
                "/string-class",
                Some("GET"),
                Certainty::Inferred,
                Some("Legacy\\Admin\\Users"),
                vec![],
            ),
            (
                "/typed",
                Some("GET"),
                Certainty::Inferred,
                Some("App\\TypedController::index"),
                vec![],
            ),
        ],
    }]);
}

#[test]
fn copied_route_text_stays_within_the_fact_limit() {
    let namespace = "N".repeat(3_000);
    let long = "m".repeat(3_000);
    let web = format!(
        "<?php\nuse Illuminate\\Support\\Facades\\Route;\n\
         Route::namespace('{namespace}')->group(function () {{\n\
         Route::namespace('{namespace}')->group(function () {{ Route::get('deep', 'X@y'); }});\n}});\n\
         Route::middleware(['{long}', '{long}'])->group(function () {{ Route::get('wide', 'X@y'); }});\n"
    );
    let repo = crate::common::indexed(&[("routes/web.php", web.as_bytes())]);
    let report = crate::support::route_report(repo.path());

    assert_eq!(report.facts.len(), 2);
    for hit in &report.facts {
        let handler = hit.fact.handler.as_deref().map_or(0, str::len);
        let middleware: usize = hit.fact.middleware.iter().map(String::len).sum();
        assert!(handler <= 4_096, "handler of {} bytes", handler);
        assert!(middleware <= 4_096, "middleware of {} bytes", middleware);
    }
    assert!(report.truncated);
}

#[test]
fn empty_middleware_names_and_relative_handlers_are_bounded() {
    let empty = "'',".repeat(3_000);
    let long = "C".repeat(5_000);
    let web = format!(
        "<?php\nuse Illuminate\\Support\\Facades\\Route;\n\
         Route::middleware([{empty}])->group(function () {{ Route::get('many', 'X@y'); }});\n\
         Route::get('long', '{long}@y');\n"
    );
    let repo = crate::common::indexed(&[("routes/web.php", web.as_bytes())]);
    let report = crate::support::route_report(repo.path());

    assert_eq!(report.facts.len(), 2);
    for hit in &report.facts {
        assert!(hit.fact.middleware.len() <= 256);
        assert!(hit.fact.handler.as_deref().map_or(0, str::len) <= 4_096);
    }
    assert!(report.truncated);
}
