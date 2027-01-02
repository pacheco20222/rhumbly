use super::*;

#[test]
fn rust_attribute_test_reaching_changed_function_is_affected() {
    let repo = repo(&[
        ("change.rs", "pub fn change() -> i32 { 1 }\n"),
        (
            "tests.rs",
            "#[test]\nfn reads() { assert_eq!(crate::change(), 1); }\n",
        ),
    ]);
    rhumbly(repo.path(), &["index"]).assert().success();
    write(repo.path(), "change.rs", "pub fn change() -> i32 { 2 }\n");

    let impact = report(repo.path(), &["--depth", "2"]);
    assert!(
        entries(&impact, "tests")
            .iter()
            .any(|test| test_dependent(&impact, test)["name"] == "reads"),
        "{impact}"
    );
}

#[test]
fn conventional_test_paths_are_recognized_without_markers() {
    let repo = repo(&[
        ("change.rs", BEFORE),
        ("tests/case.rs", "fn integration_test() { change(); }\n"),
        ("test/case.rs", "fn singular_test() { change(); }\n"),
        ("DomainTests/case.rs", "fn suffix_test() { change(); }\n"),
        ("Domain.Tests/case.rs", "fn dotted_test() { change(); }\n"),
        ("case_test.rs", "fn filename_test() { change(); }\n"),
        ("case.rs", "fn helper() { change(); }\n"),
    ]);
    indexed_change(repo.path());

    let impact = report(repo.path(), &["--budget", "65536"]);
    assert!(!has_reason(&impact, "truncated"));
    let mut paths: Vec<_> = entries(&impact, "tests")
        .iter()
        .map(|test| {
            assert_eq!(test["reason"], "path");
            let dependent = test_dependent(&impact, test);
            assert_eq!(dependent["certainty"], "candidate");
            dependent["path"].as_str().expect("test path")
        })
        .collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            "Domain.Tests/case.rs",
            "DomainTests/case.rs",
            "case_test.rs",
            "test/case.rs",
            "tests/case.rs"
        ]
    );
}

#[test]
fn php_test_file_is_recognized_without_a_test_marker() {
    let repo = repo(&[
        ("source.php", "<?php function change() { return 1; }\n"),
        ("ExampleTest.php", "<?php function helper() { change(); }\n"),
    ]);
    write(
        repo.path(),
        "source.php",
        "<?php function change() { return 2; }\n",
    );
    rhumbly(repo.path(), &["index"]).assert().success();

    let impact = report(repo.path(), &[]);
    let tests = entries(&impact, "tests");
    assert_eq!(tests.len(), 1);
    assert_eq!(
        test_dependent(&impact, &tests[0])["path"],
        "ExampleTest.php"
    );
    assert_eq!(tests[0]["reason"], "path");
}

#[test]
fn csharp_marker_test_is_reached_from_a_changed_method() {
    let source = "class Service { public static int Read() { return 1; } }\n";
    let repo = repo(&[
        ("Service.cs", source),
        (
            "Cases.cs",
            "class Cases { [Fact] public void Reads() { Service.Read(); } }\n",
        ),
    ]);
    write(repo.path(), "Service.cs", source.replace('1', "2"));
    rhumbly(repo.path(), &["index"]).assert().success();

    let impact = report(repo.path(), &[]);
    let changes = entries(&impact, "changed_symbols");
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["name"], "Read");
    assert_eq!(changes[0]["kind"], "modified");
    assert_eq!(changes[0]["context"]["name"], "Service");
    assert_marker_path(&impact, "Reads", "Read");
}

#[test]
fn csharp_changed_handler_reaches_only_the_route_that_names_it() {
    let source = "class Login { public static int Handle() { return 1; } }\n";
    let repo = repo(&[
        ("Login.cs", source),
        (
            "Logout.cs",
            "class Logout { public static int Handle() { return 1; } }\n",
        ),
        (
            "Routes.cs",
            "class Routes {\n    void In(App app) { app.MapPost(\"/in\", Login.Handle); }\n    void Out(App app) { app.MapPost(\"/out\", Logout.Handle); }\n}\n",
        ),
    ]);
    rhumbly(repo.path(), &["index"]).assert().success();
    // Without a new index the changed file is read from the worktree, not from the snapshot.
    write(repo.path(), "Login.cs", source.replace('1', "2"));
    for _ in 0..2 {
        let impact = report(repo.path(), &[]);
        let names: Vec<_> = entries(&impact, "dependents")
            .iter()
            .map(|dependent| dependent["name"].clone())
            .collect();
        assert_eq!(names, ["In"]);
        rhumbly(repo.path(), &["index"]).assert().success();
    }
}

#[test]
fn php_marker_test_is_reached_from_a_changed_function() {
    let source = "<?php function read_value() { return 1; }\n";
    let repo = repo(&[
        ("source.php", source),
        (
            "Cases.php",
            "<?php class Cases { #[Test] public function reads() { read_value(); } }\n",
        ),
    ]);
    write(repo.path(), "source.php", source.replace('1', "2"));
    rhumbly(repo.path(), &["index"]).assert().success();

    let impact = report(repo.path(), &[]);
    let changes = entries(&impact, "changed_symbols");
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["name"], "read_value");
    assert_eq!(changes[0]["kind"], "modified");
    assert_marker_path(&impact, "reads", "read_value");
}

fn assert_marker_path(impact: &Value, test_name: &str, target: &str) {
    let tests = entries(impact, "tests");
    assert_eq!(tests.len(), 1);
    assert_eq!(tests[0]["reason"], "marker");
    let dependent = test_dependent(impact, &tests[0]);
    assert_eq!(dependent["name"], test_name);
    let paths = entries(dependent, "impact_paths");
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0]["changed_symbol"]["name"], target);
    let links = entries(&paths[0], "links");
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["target"]["name"], target);
    assert_eq!(links[0]["caller"]["name"], test_name);
}

#[test]
fn a_deleted_type_member_seeds_candidate_callers_using_base_evidence() {
    let repo = repo(&[
        (
            "Service.cs",
            "class Service { public static void Gone() {} public static void Stays() {} }\n",
        ),
        (
            "Cases.cs",
            "class Cases { public void CallsGone() { Service.Gone(); } }\n",
        ),
    ]);
    write(
        repo.path(),
        "Service.cs",
        "class Service { public static void Stays() {} }\n",
    );
    rhumbly(repo.path(), &["index"]).assert().success();

    let impact = report(repo.path(), &[]);
    let changes = entries(&impact, "changed_symbols");
    let deleted = changes
        .iter()
        .find(|change| change["name"] == "Gone")
        .expect("deleted method");
    assert_eq!(deleted["kind"], "deleted");
    assert_eq!(deleted["provenance"]["revision"], impact["base_revision"]);
    let dependents = entries(&impact, "dependents");
    let caller = dependents
        .iter()
        .find(|item| item["name"] == "CallsGone")
        .expect("candidate caller");
    let paths = entries(caller, "impact_paths");
    assert!(
        paths.iter().any(
            |path| path["changed_symbol"]["name"] == "Gone" && path["certainty"] == "candidate"
        ),
        "{paths:?}"
    );
}

#[test]
fn dynamic_php_calls_are_reported_even_with_a_fresh_index() {
    let repo = repo(&[("script.php", "<?php echo 1;\n")]);
    write(repo.path(), "script.php", "<?php $callable();\n");
    let fallback = report(repo.path(), &[]);
    assert!(has_reason(&fallback, "dynamic_calls_in_changed_files"));

    rhumbly(repo.path(), &["index"]).assert().success();
    let indexed = report(repo.path(), &["--strict"]);
    assert_eq!(indexed["freshness"], "fresh");
    assert!(has_reason(&indexed, "dynamic_calls_in_changed_files"));
    assert!(
        entries(&indexed["test_recommendation"], "reasons")
            .contains(&Value::from("unsupported_language_or_dynamic_calls"))
    );
}

#[test]
fn typescript_and_python_test_filenames_are_recognized_without_markers() {
    for (source_path, test_path, before, after, tests_source) in [
        (
            "module.ts",
            "module.spec.ts",
            "function change() { return 1; }\n",
            "function change() { return 2; }\n",
            "function helper() { change(); }\n",
        ),
        (
            "module.py",
            "test_module.py",
            "def change(): return 1\n",
            "def change(): return 2\n",
            "def helper(): change()\n",
        ),
    ] {
        let repo = repo(&[(source_path, before), (test_path, tests_source)]);
        write(repo.path(), source_path, after);
        rhumbly(repo.path(), &["index"]).assert().success();

        let impact = report(repo.path(), &[]);
        let tests = entries(&impact, "tests");
        assert_eq!(tests.len(), 1, "{impact}");
        assert_eq!(tests[0]["reason"], "path");
        assert_eq!(test_dependent(&impact, &tests[0])["path"], test_path);
    }
}

#[test]
fn go_test_markers_are_scoped_to_test_files() {
    let repo = repo(&[
        (
            "change.go",
            "package service\nfunc change() int { return 1 }\n",
        ),
        (
            "case_test.go",
            "package service\nimport \"testing\"\nfunc TestChange(t *testing.T) { change() }\n",
        ),
        (
            "case.go",
            "package service\nfunc TestSameNamePattern() { change() }\n",
        ),
    ]);
    write(
        repo.path(),
        "change.go",
        "package service\nfunc change() int { return 2 }\n",
    );
    rhumbly(repo.path(), &["index"]).assert().success();

    let impact = report(repo.path(), &[]);
    let tests = entries(&impact, "tests");
    assert_eq!(tests.len(), 1, "{impact}");
    assert_eq!(tests[0]["reason"], "marker");
    assert_eq!(test_dependent(&impact, &tests[0])["path"], "case_test.go");
}

#[test]
fn rust_test_in_edited_file_is_affected_with_a_stale_index() {
    let before =
        "fn change() -> i32 { 1 }\n#[test]\nfn checks_change() { assert_eq!(change(), 1); }\n";
    let repo = repo(&[("lib.rs", before)]);
    rhumbly(repo.path(), &["index"]).assert().success();
    write(repo.path(), "lib.rs", before.replace("{ 1 }", "{ 2 }"));

    let impact = report(repo.path(), &["--depth", "2"]);
    assert!(
        entries(&impact, "tests")
            .iter()
            .any(|test| { test_dependent(&impact, test)["name"] == "checks_change" }),
        "{impact}"
    );
}

#[test]
fn rust_affected_test_uses_the_current_call_site_after_the_file_shifts() {
    let before = "fn change() -> i32 { 1 }\n#[test]\nfn checks_change() { let _ = change(); }\n";
    let repo = repo(&[("lib.rs", before)]);
    rhumbly(repo.path(), &["index"]).assert().success();
    let after = before.replace("{ 1 }", "{\n    2\n}");
    write(repo.path(), "lib.rs", &after);
    let affected = rhumbly(repo.path(), &["--format", "json", "tests", "--affected"])
        .assert()
        .success();
    let report: serde_json::Value =
        serde_json::from_slice(&affected.get_output().stdout).expect("affected tests");
    assert!(
        entries(&report, "tests")
            .iter()
            .any(|test| test["name"] == "checks_change"),
        "{report}"
    );
}

#[test]
fn rust_test_reaches_a_changed_function_through_an_explicit_import_alias() {
    let repo = repo(&[
        (
            "lib.rs",
            "mod implementation;\nuse crate::implementation::change as under_test;\n#[test]\nfn checks_import() { let _ = under_test(); }\n",
        ),
        ("implementation.rs", "pub fn change() -> i32 { 1 }\n"),
    ]);
    rhumbly(repo.path(), &["index"]).assert().success();
    write(
        repo.path(),
        "implementation.rs",
        "pub fn change() -> i32 { 2 }\n",
    );
    let impact = report(repo.path(), &["--depth", "2"]);
    assert!(
        entries(&impact, "tests")
            .iter()
            .any(|test| { test_dependent(&impact, test)["name"] == "checks_import" }),
        "{impact}"
    );
}

#[test]
fn added_and_modified_tests_are_affected_without_reaching_another_change() {
    let before = "#[test]\nfn existing() { assert_eq!(1, 1); }\n";
    let repo = repo(&[("cases.rs", before)]);
    write(
        repo.path(),
        "cases.rs",
        "#[test]\nfn existing() { assert_eq!(2, 2); }\n#[test]\nfn added() {}\n",
    );

    let impact = report(repo.path(), &[]);
    let names: std::collections::BTreeSet<_> = entries(&impact, "tests")
        .iter()
        .map(|test| {
            test_dependent(&impact, test)["name"]
                .as_str()
                .expect("test name")
        })
        .collect();
    assert_eq!(
        names,
        ["added", "existing"].into_iter().collect(),
        "{impact}"
    );
}

#[test]
fn an_unreached_marker_has_different_uncertainty_than_no_marker() {
    for (definition, expected) in [
        ("fn other() {}", "no_test_markers_found"),
        ("#[test]\nfn other() {}", "test_markers_not_reached"),
    ] {
        let caller = format!("fn helper() {{ change(); }}\n{definition}\n");
        let repo = repo(&[("change.rs", BEFORE), ("caller.rs", &caller)]);
        indexed_change(repo.path());

        let impact = report(repo.path(), &[]);
        assert!(entries(&impact, "tests").is_empty(), "{impact}");
        assert!(has_reason(&impact, expected), "{impact}");
        assert_eq!(
            has_reason(&impact, "no_test_markers_found"),
            expected == "no_test_markers_found"
        );
    }
}

#[test]
fn added_test_definitions_are_selected_in_supported_languages() {
    for (path, source, name) in [
        (
            "tests/App.Tests/OtherTests.cs",
            "class OtherTests { [Fact] public void Reads() {} }",
            "Reads",
        ),
        (
            "Cases.php",
            "<?php class Cases { #[Test] public function reads() {} }",
            "reads",
        ),
        (
            "case_test.go",
            "package service\nimport \"testing\"\nfunc TestReads(t *testing.T) {}\n",
            "TestReads",
        ),
        ("case.py", "def test_reads():\n    pass\n", "test_reads"),
        ("case.ts", "test('reads', () => {});\n", "reads"),
        (
            "case.js",
            "describe('suite', () => { it('reads', () => {}); });\n",
            "reads",
        ),
    ] {
        let repo = repo(&[("service.rs", BEFORE)]);
        write(repo.path(), path, source);

        let impact = report(repo.path(), &[]);
        assert!(
            entries(&impact, "tests").iter().any(|test| {
                test["reason"] == "marker" && test_dependent(&impact, test)["name"] == name
            }),
            "{path}: {impact}"
        );
        assert!(!has_reason(&impact, "no_test_markers_found"));
    }
}

#[test]
fn adding_a_rust_test_attribute_selects_the_existing_function() {
    let repo = repo(&[("case.rs", "fn reads() {}\n")]);
    write(repo.path(), "case.rs", "#[test]\nfn reads() {}\n");
    let impact = report(repo.path(), &[]);
    let tests = entries(&impact, "tests");
    assert_eq!(tests.len(), 1, "{impact}");
    assert_eq!(test_dependent(&impact, &tests[0])["name"], "reads");
}

#[test]
fn a_clean_tree_preserves_uncertainty_when_the_index_is_unavailable() {
    let repo = repo(&[("service.rs", BEFORE)]);
    let result = rhumbly(repo.path(), &["tests", "--affected", "--format", "compact"])
        .assert()
        .success();
    let text = std::str::from_utf8(&result.get_output().stdout).expect("UTF-8");
    assert!(text.starts_with("no changes to compare:"), "{text}");
    assert!(text.contains("uncertainty stale_index"), "{text}");
    assert!(!text.contains("full_suite"), "{text}");
}
