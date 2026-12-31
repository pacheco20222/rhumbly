//! Cross-file Laravel routing claims (`RouteServiceProvider`, defaults, conflicts) and panels.

use crate::support::{LaravelCase, assert_laravel_cases};
use rhumbly_core::Certainty;

#[test]
fn laravel_file_prefixes_defaults_and_conflicts() {
    assert_laravel_cases(&[
        LaravelCase {
            name: "A2: RouteServiceProvider with base_path and default routes without bootstrap",
            files: &[
                (
                    "app/Providers/RouteServiceProvider.php",
                    br#"<?php
namespace App\Providers;
use Illuminate\Support\Facades\Route;
class RouteServiceProvider {
    public function boot() {
        Route::middleware('api')->prefix('api/v2')->group(base_path('routes/api.php'));
    }
}
"#,
                ),
                (
                    "routes/api.php",
                    b"<?php\nRoute::get('status', fn () => 'ok');\n",
                ),
            ],
            expected: vec![(
                "/api/v2/status",
                Some("GET"),
                Certainty::Inferred,
                Some("closure"),
                vec!["api"],
            )],
        },
        LaravelCase {
            name: "A2: default routes/web.php and routes/api.php without bootstrap, unclaimed custom file",
            files: &[
                ("routes/web.php", b"<?php Route::get('about', fn () => 1);"),
                ("routes/api.php", b"<?php Route::get('users', fn () => 1);"),
                (
                    "routes/custom.php",
                    b"<?php Route::get('secret', fn () => 1);",
                ),
            ],
            expected: vec![
                (
                    "/about",
                    Some("GET"),
                    Certainty::Inferred,
                    Some("closure"),
                    vec![],
                ),
                (
                    "/api/users",
                    Some("GET"),
                    Certainty::Inferred,
                    Some("closure"),
                    vec![],
                ),
                (
                    "secret",
                    Some("GET"),
                    Certainty::Unresolved,
                    Some("closure"),
                    vec![],
                ),
            ],
        },
        LaravelCase {
            name: "A2 negative: two bootstrap files conflicting -> unresolved",
            files: &[
                (
                    "bootstrap/app.php",
                    b"<?php Application::configure()->withRouting(api: __DIR__.'/../routes/api.php', apiPrefix: 'v1');",
                ),
                (
                    "bootstrap/app2.php",
                    b"<?php Application::configure()->withRouting(api: __DIR__.'/../routes/api.php', apiPrefix: 'v2');",
                ),
                ("routes/api.php", b"<?php Route::get('items', fn () => 1);"),
            ],
            expected: vec![(
                "items",
                Some("GET"),
                Certainty::Unresolved,
                Some("closure"),
                vec![],
            )],
        },
    ]);
}

const ADMIN_PANEL_PROVIDER: &[u8] = br#"<?php
namespace App\Providers\Filament;
use Filament\Panel;
use Filament\PanelProvider;
use Illuminate\Support\Facades\Route;
class AdminPanelProvider extends PanelProvider {
    public function panel(Panel $panel): Panel {
        return $panel->id('admin')->path('panel')
            ->authenticatedRoutes(function () {
                Route::get('stats', fn () => 'ok');
            })
            ->routes(function () {
                Route::post('hook', fn () => 'ok');
            });
    }
}
"#;

const VARIABLE_PANEL_PROVIDER: &[u8] = br#"<?php
namespace App\Providers\Filament;
use Filament\PanelProvider;
use Illuminate\Support\Facades\Route;
class VarPanelProvider extends PanelProvider {
    public function panel($panel) {
        return $panel->path($x)->routes(function () {
            Route::get('dyn', fn () => 'ok');
        });
    }
}
"#;

const TWO_PATH_PANEL_PROVIDER: &[u8] = br#"<?php
namespace App\Providers\Filament;
use Filament\PanelProvider;
use Illuminate\Support\Facades\Route;
class TwoPathPanelProvider extends PanelProvider {
    public function panel($panel) {
        return $panel->path('a')->path('b')->routes(function () {
            Route::get('dup', fn () => 'ok');
        });
    }
}
"#;

#[test]
fn laravel_panel_provider_routes() {
    assert_laravel_cases(&[LaravelCase {
        name: "A3: PanelProvider with single literal path, variable path, two paths",
        files: &[
            (
                "app/Providers/Filament/AdminPanelProvider.php",
                ADMIN_PANEL_PROVIDER,
            ),
            (
                "app/Providers/Filament/VarPanelProvider.php",
                VARIABLE_PANEL_PROVIDER,
            ),
            (
                "app/Providers/Filament/TwoPathPanelProvider.php",
                TWO_PATH_PANEL_PROVIDER,
            ),
        ],
        expected: vec![
            (
                "/panel/hook",
                Some("POST"),
                Certainty::Inferred,
                Some("closure"),
                vec![],
            ),
            (
                "/panel/stats",
                Some("GET"),
                Certainty::Inferred,
                Some("closure"),
                vec![],
            ),
            (
                "dup",
                Some("GET"),
                Certainty::Unresolved,
                Some("closure"),
                vec![],
            ),
            (
                "dyn",
                Some("GET"),
                Certainty::Unresolved,
                Some("closure"),
                vec![],
            ),
        ],
    }]);
}

#[test]
fn laravel_panel_path_belongs_to_panel_chain() {
    assert_laravel_cases(&[LaravelCase {
        name: "B6: ignore path calls inside an argument or on a different receiver",
        files: &[(
            "app/Providers/AdminPanelProvider.php",
            br#"<?php
use Filament\PanelProvider;
class AdminPanelProvider extends PanelProvider {
    public function panel($p) {
        return $p->id($other->path('other'))->path('admin')
            ->routes(fn () => Route::get('ok', 'X@m'));
    }
}
"#,
        )],
        expected: vec![(
            "/admin/ok",
            Some("GET"),
            Certainty::Inferred,
            Some("X::m"),
            vec![],
        )],
    }]);
}
