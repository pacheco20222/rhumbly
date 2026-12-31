//! Yii 1.1 controller, module, inheritance, and large-file route extraction tests.

use crate::{
    common,
    support::{YiiCase, assert_yii_cases, route_report, route_rows},
};
use rhumbly_core::Certainty;

#[test]
fn yii_controller_actions_and_subfolders() {
    assert_yii_cases(&[
        YiiCase {
            name: "direct CController, default visibility, camelCase, case-insensitive, actions()",
            files: &[(
                "protected/controllers/SiteController.php",
                br#"<?php
class SiteController extends CController {
    function actionIndex() {}
    public function actionConfirmarSolucion($id) {}
    public function ACTIONUpperCase() {}
    private function actionSecret() {}
    protected function actionInternal() {}
    public static function actionStaticMethod() {}
    public function action() {}
    // public function actionCommented() {}
    public function actions() {
        return array(
            'captcha' => array('class' => 'CCaptchaAction'),
            'page' => 'CViewAction',
        );
    }
}
"#,
            )],
            expected: &[
                ("site/captcha", None, Certainty::Inferred),
                ("site/confirmarSolucion", None, Certainty::Inferred),
                ("site/index", None, Certainty::Inferred),
                ("site/page", None, Certainty::Inferred),
                ("site/upperCase", None, Certainty::Inferred),
            ],
        },
        YiiCase {
            name: "unindexed Controller base and subfolder controller ID",
            files: &[(
                "protected/controllers/admin/UserController.php",
                br#"<?php
class UserController extends Controller {
    public function actionList() {}
}
"#,
            )],
            expected: &[("admin/user/list", None, Certainty::Inferred)],
        },
    ]);
}

#[test]
fn yii_modules_and_nested_modules_with_cwebmodule() {
    assert_yii_cases(&[YiiCase {
        name: "module and nested module with CWebModule",
        files: &[
            (
                "protected/components/Controller.php",
                b"<?php\nclass Controller extends CController {}\n",
            ),
            (
                "protected/modules/panel/PanelModule.php",
                b"<?php\nclass PanelModule extends CWebModule {}\n",
            ),
            (
                "protected/modules/panel/controllers/FeedbackController.php",
                b"<?php\nclass FeedbackController extends Controller { public function actionDetalle($id) {} }\n",
            ),
            (
                "protected/modules/panel/modules/billing/BillingModule.php",
                b"<?php\nclass BillingModule extends CWebModule {}\n",
            ),
            (
                "protected/modules/panel/modules/billing/controllers/InvoiceController.php",
                b"<?php\nclass InvoiceController extends Controller { public function actionShow() {} }\n",
            ),
        ],
        expected: &[
            ("panel/billing/invoice/show", None, Certainty::Inferred),
            ("panel/feedback/detalle", None, Certainty::Inferred),
        ],
    }]);
}

#[test]
fn yii_inheritance_and_negative_controller_filters() {
    assert_yii_cases(&[
        YiiCase {
            name: "indexed inheritance up to 8 steps and abstract controller skipped",
            files: &[
                (
                    "protected/components/Base1.php",
                    b"<?php\nabstract class Base1 extends CController { public function actionInherited() {} }\n",
                ),
                (
                    "protected/components/Base2.php",
                    b"<?php\nclass Base2 extends Base1 {}\n",
                ),
                (
                    "protected/controllers/AbstractController.php",
                    b"<?php\nabstract class AbstractController extends Base2 { public function actionSkipMe() {} }\n",
                ),
                (
                    "protected/controllers/ConcreteController.php",
                    b"<?php\nclass ConcreteController extends AbstractController { public function actionRun() {} }\n",
                ),
            ],
            expected: &[("concrete/run", None, Certainty::Inferred)],
        },
        YiiCase {
            name: "negative: outside controllers folder, wrong filename, non-CController base",
            files: &[
                (
                    "protected/models/FakeController.php",
                    b"<?php\nclass FakeController extends CController { public function actionNo() {} }\n",
                ),
                (
                    "protected/controllers/OtherName.php",
                    b"<?php\nclass MismatchController extends CController { public function actionNo() {} }\n",
                ),
                (
                    "protected/components/OtherBase.php",
                    b"<?php\nclass OtherBase {}\n",
                ),
                (
                    "protected/controllers/UnrelatedController.php",
                    b"<?php\nclass UnrelatedController extends OtherBase { public function actionNo() {} }\n",
                ),
            ],
            expected: &[],
        },
    ]);
}

#[test]
fn yii_unknown_module_is_unresolved_while_non_module_controller_stays_inferred() {
    const ACTION_GO: &[u8] =
        b"<?php\nclass AController extends CController { public function actionGo() {} }\n";
    assert_yii_cases(&[
        YiiCase {
            name: "controller under modules/<x>/controllers without <X>Module.php is unresolved",
            files: &[("protected/modules/x/controllers/AController.php", ACTION_GO)],
            expected: &[("a/go", None, Certainty::Unresolved)],
        },
        YiiCase {
            name: "controller under modules/<x>/controllers when <X>Module.php does not extend CWebModule",
            files: &[
                (
                    "protected/modules/x/XModule.php",
                    b"<?php\nclass XModule extends OtherBase {}\n",
                ),
                ("protected/modules/x/controllers/AController.php", ACTION_GO),
            ],
            expected: &[("a/go", None, Certainty::Unresolved)],
        },
        YiiCase {
            name: "nested module without inner CWebModule stays unresolved with same name",
            files: &[
                (
                    "protected/modules/panel/PanelModule.php",
                    b"<?php\nclass PanelModule extends CWebModule {}\n",
                ),
                (
                    "protected/modules/panel/modules/x/controllers/AController.php",
                    ACTION_GO,
                ),
            ],
            expected: &[("a/go", None, Certainty::Unresolved)],
        },
        YiiCase {
            name: "controller in controllers folder not below modules stays inferred",
            files: &[("protected/controllers/AController.php", ACTION_GO)],
            expected: &[("a/go", None, Certainty::Inferred)],
        },
    ]);
}

#[test]
fn yii_finds_an_action_after_many_controller_methods() {
    let _fixture = crate::support::LARGE_PHP_FIXTURE
        .lock()
        .expect("fixture lock");
    let mut source = String::from("<?php\nclass HugeController extends CController {\n");
    for index in 0..500 {
        source.push_str("    private function helper");
        source.push_str(&index.to_string());
        source.push_str("($a, $b) {\n        $x = $a + $b;\n        return $x * 2;\n    }\n");
    }
    source.push_str("    public function actionTail() {}\n}\n");
    let repo = common::indexed(&[(
        "protected/controllers/HugeController.php",
        source.as_bytes(),
    )]);
    let report = route_report(repo.path());
    assert!(!report.truncated, "partial: {:?}", report.partial_reasons);
    assert_eq!(
        route_rows(&report),
        [("huge/tail", None, Certainty::Inferred)]
    );
    assert_eq!(
        report.facts[0].fact.handler.as_deref(),
        Some("HugeController::actionTail")
    );
}

#[test]
fn yii_resolves_qualified_bases_and_imported_aliases() {
    assert_yii_cases(&[YiiCase {
        name: "B7: resolve namespaced and imported bases without mistaking Yii 2 for Yii 1",
        files: &[
            ("protected/components/Base.php", br"<?php namespace Legacy; use \CController as Core; class Base extends Core {}"),
            ("protected/controllers/AliasController.php", br"<?php namespace App; use Legacy\Base as ParentController; class AliasController extends ParentController { function actionIndex() {} }"),
            ("protected/controllers/ModernController.php", br"<?php namespace App; use yii\web\Controller; class ModernController extends Controller { function actionIndex() {} }"),
            ("protected/controllers/LocalController.php", br"<?php namespace App; class LocalController extends CController { function actionIndex() {} }"),
        ],
        expected: &[
            ("alias/index", None, Certainty::Inferred),
            ("local/index", None, Certainty::Unresolved),
            ("modern/index", None, Certainty::Unresolved),
        ],
    }]);
}

#[test]
fn yii_prefers_the_nearest_application_and_reports_ties() {
    assert_yii_cases(&[YiiCase {
        name: "B8: conflicting global bases in different applications and ties within one",
        files: &[
            (
                "a/protected/components/ParentBase.php",
                b"<?php class ParentBase extends CController {}",
            ),
            (
                "b/protected/components/ParentBase.php",
                b"<?php class ParentBase extends Unrelated {}",
            ),
            (
                "a/protected/controllers/SiteController.php",
                b"<?php class SiteController extends ParentBase { function actionIndex() {} }",
            ),
            (
                "c/protected/controllers/WideController.php",
                b"<?php class WideController extends ParentBase { function actionIndex() {} }",
            ),
            (
                "a/protected/left/OtherBase.php",
                b"<?php class OtherBase extends CController {}",
            ),
            (
                "a/protected/right/OtherBase.php",
                b"<?php class OtherBase extends CController {}",
            ),
            (
                "a/protected/controllers/TiedController.php",
                b"<?php class TiedController extends OtherBase { function actionIndex() {} }",
            ),
        ],
        expected: &[
            ("site/index", None, Certainty::Inferred),
            ("tied/index", None, Certainty::Unresolved),
            ("wide/index", None, Certainty::Unresolved),
        ],
    }]);
}

#[test]
fn yii_action_provider_key_is_not_a_route() {
    assert_yii_cases(&[YiiCase {
        name: "B9: trailing dot identifies an action provider",
        files: &[("protected/controllers/ProviderController.php", b"<?php class ProviderController extends CController { function actions() { return ['admin.' => 'AdminProvider', 'single' => 'SingleAction']; } }")],
        expected: &[("provider/single", None, Certainty::Inferred)],
    }]);
}

#[test]
fn yii_unindexed_controller_base_leaves_an_unresolved_route() {
    assert_yii_cases(&[YiiCase {
        name: "direct and transitive unindexed bases",
        files: &[
            ("protected/controllers/DirectController.php", b"<?php class DirectController extends CExtController { function actionIndex() {} }"),
            ("protected/components/LocalBase.php", b"<?php class LocalBase extends RController {}"),
            ("protected/controllers/IndirectController.php", b"<?php class IndirectController extends LocalBase { function actionIndex() {} }"),
        ],
        expected: &[
            ("direct/index", None, Certainty::Unresolved),
            ("indirect/index", None, Certainty::Unresolved),
        ],
    }]);
}

#[test]
fn yii_dynamic_actions_returns_make_coverage_partial() {
    for (index, expression) in [
        "array_merge(parent::actions(), array('other' => 'OtherAction'))",
        "$actions",
    ]
    .into_iter()
    .enumerate()
    {
        let source = format!(
            "<?php class DynamicController extends CController {{
            function actionIndex() {{}}
            function actions() {{ return {expression}; }}
        }}"
        );
        let repo = common::indexed(&[(
            "protected/controllers/DynamicController.php",
            source.as_bytes(),
        )]);
        let report = route_report(repo.path());
        assert_eq!(
            route_rows(&report),
            [("dynamic/index", None, Certainty::Inferred)]
        );
        assert!(
            report.truncated && !report.partial_reasons.is_empty(),
            "case {index}: {expression}"
        );
    }
}
