#![forbid(unsafe_code)]

use anyhow::{Context, Result};
use assert_cmd::Command;
use serde_json::Value;
use std::{collections::BTreeSet, fs, path::Path};
use tempfile::{TempDir, tempdir};

fn rhumbly(repo: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rhumbly"));
    command.arg("--repo").arg(repo).args(args);
    command
}

fn indexed(files: &[(&str, &[u8])]) -> Result<TempDir> {
    let repo = tempdir()?;
    for (path, bytes) in files {
        let full = repo.path().join(path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(full, bytes)?;
    }
    rhumbly(repo.path(), &["index"]).assert().success();
    Ok(repo)
}

fn run_text(repo: &Path, args: &[&str]) -> Result<String> {
    let output = rhumbly(repo, args).assert().success();
    Ok(String::from_utf8(output.get_output().stdout.clone())?)
}

fn compact(repo: &Path) -> Result<String> {
    run_text(repo, &["app", "--format", "compact"])
}

#[test]
fn route_with_get_and_head_shares_one_row_and_bare_route_omits_method() -> Result<()> {
    let alerts = "static class Alerts {\n    public static void Map(RouteGroupBuilder group) {\n        group.MapMethods(\"/alerts/\", new[] { \"GET\", \"HEAD\" }, () => \"ok\");\n        group.MapDelete(\"/alerts/{pk}/\", () => \"ok\");\n    }\n}\n";
    let repo = indexed(&[
        (
            "src/Program.cs",
            b"Alerts.Map(app.MapGroup(\"/api/v1\"));\n",
        ),
        ("src/AlertsModule.cs", alerts.as_bytes()),
        (
            "src/Ping.php",
            b"<?php\n#[Route('/ping')]\nfunction ping() {}\n",
        ),
    ])?;
    let text = compact(repo.path())?;
    for expected in [
        "3 route facts  inferred  rhumbly.framework.aspnetcore/1\n",
        "src/AlertsModule.cs\n  GET, HEAD /api/v1/alerts/ : 3\n  DELETE /api/v1/alerts/{pk}/ : 4\n",
        "1 route fact  explicit  rhumbly.framework.php_web/1\nsrc/Ping.php\n  /ping : 2\n",
    ] {
        assert!(text.contains(expected), "missing `{expected}`:\n{text}");
    }
    Ok(())
}

#[test]
fn same_url_on_two_lines_stays_distinct_and_nothing_is_merged_away() -> Result<()> {
    let csharp = "app.MapGet(\"/items\", () => \"a\");\napp.MapPost(\"/items\", () => \"b\");\napp.MapGet(\"/items\", () => \"c\");\n";
    let repo = indexed(&[("Program.cs", csharp.as_bytes())])?;
    let text = compact(repo.path())?;
    assert!(
        text.contains(
            "3 route facts  explicit  rhumbly.framework.aspnetcore/1\nProgram.cs\n  GET /items : 1, 3\n  POST /items : 2\n"
        ),
        "{text}"
    );
    Ok(())
}

#[test]
fn routes_of_two_adapters_and_two_certainties_make_separate_sections() -> Result<()> {
    let csharp = "app.MapGet(\"/cs/explicit\", () => \"a\");\nvar group = app.MapGroup(\"/cs\");\ngroup.MapGet(\"/inferred\", () => \"b\");\n";
    let py = "from fastapi import FastAPI\napp = FastAPI()\n@app.get(\"/py/explicit\")\ndef a(): pass\n@router.get(\"/py/inferred\")\ndef b(): pass\n";
    let repo = indexed(&[("a.cs", csharp.as_bytes()), ("b.py", py.as_bytes())])?;
    let text = compact(repo.path())?;
    for section in [
        "1 route fact  explicit  rhumbly.framework.aspnetcore/1",
        "1 route fact  inferred  rhumbly.framework.aspnetcore/1",
        "1 route fact  explicit  rhumbly.framework.python_web/1",
        "1 route fact  inferred  rhumbly.framework.python_web/1",
    ] {
        assert!(text.contains(section), "missing `{section}`:\n{text}");
    }
    Ok(())
}

#[test]
fn di_container_and_workflow_facts_use_arrow_and_merge_lines_in_one_file() -> Result<()> {
    let compose = "services:\n  web:\n    image: nginx:1.25\n";
    let workflow = "on: push\njobs:\n  build:\n    steps:\n      - uses: actions/checkout@v4\n      - uses: actions/checkout@v4\n  deploy:\n    needs: build\n";
    let repo = indexed(&[
        (
            "Program.cs",
            b"builder.Services.AddScoped<IClock, SystemClock>();\n",
        ),
        ("Dockerfile", b"FROM alpine\n"),
        ("docker-compose.yml", compose.as_bytes()),
        (".github/workflows/ci.yml", workflow.as_bytes()),
    ])?;
    let text = compact(repo.path())?;
    for expected in [
        "1 di_registration fact  explicit  rhumbly.framework.aspnetcore/1\nProgram.cs\n  IClock -> SystemClock : 1",
        "2 container_image facts  explicit  rhumbly.infra.docker/1",
        "Dockerfile\n  alpine : 1",
        "docker-compose.yml\n  nginx:1.25 -> web : 3",
        "2 ci_action facts  explicit  rhumbly.infra.github_actions/1\n.github/workflows/ci.yml\n  actions/checkout@v4 : 5, 6",
        "1 dependency fact  explicit  rhumbly.infra.github_actions/1\n.github/workflows/ci.yml\n  deploy -> build : 8",
    ] {
        assert!(text.contains(expected), "missing `{expected}`:\n{text}");
    }
    Ok(())
}

#[test]
fn crlf_multibyte_and_unterminated_last_line_report_exact_line_numbers() -> Result<()> {
    let source = "// café 🚀 line 1\r\napp.MapGet(\"/line-two\", () => \"ok\");\r\n// こんにちは line 3\r\napp.MapPost(\"/last-line\", () => \"ok\")";
    let repo = indexed(&[("Routes.cs", source.as_bytes())])?;
    let text = compact(repo.path())?;
    assert!(
        text.contains("Routes.cs\n  GET /line-two : 2\n  POST /last-line : 4\n"),
        "{text}"
    );
    Ok(())
}

#[test]
fn control_characters_in_name_target_and_path_are_escaped_on_one_line() -> Result<()> {
    let csharp = "app.MapMethods(\"/bad\x1burl\", new[] { \"handler\x1bname\" }, () => \"ok\");\n";
    let repo = indexed(&[
        ("Program.cs", csharp.as_bytes()),
        ("Dockerfile\u{202e}", b"FROM alpine\n"),
    ])?;
    let text = compact(repo.path())?;
    assert!(
        !text.contains('\x1b') && !text.contains('\u{202e}'),
        "{text}"
    );
    assert!(
        text.contains("Program.cs\n  /bad\\u{1b}url -> handler\\u{1b}name : 1\n"),
        "{text}"
    );
    assert!(
        text.contains("Dockerfile\\u{202e}\n  alpine : 1\n"),
        "{text}"
    );
    Ok(())
}

#[test]
fn limit_partial_no_index_and_unknown_path_keep_first_line_and_notices() -> Result<()> {
    let unindexed = tempdir()?;
    assert_eq!(
        compact(unindexed.path())?.trim_end(),
        "no published index; run `rhumbly index`\napp: unavailable  0 facts"
    );

    let huge = format!("//{}\n", " ".repeat(1_048_576));
    let repo = indexed(&[
        ("Dockerfile", b"FROM alpine\nEXPOSE 80\n"),
        ("Oversized.cs", huge.as_bytes()),
    ])?;

    let limited = run_text(repo.path(), &["app", "--limit", "1", "--format", "compact"])?;
    let first = limited.lines().next().context("first line")?;
    assert!(
        first.starts_with("app: ") && first.contains("  1 fact  ") && first.contains("truncated"),
        "{limited}"
    );
    let partial = compact(repo.path())?;
    let partial_first = partial.lines().next().context("partial first line")?;
    assert!(
        partial_first.contains("partial") && partial_first.contains("Oversized.cs"),
        "{partial}"
    );

    let unknown = run_text(
        repo.path(),
        &["app", "--path", "missing/**", "--format", "compact"],
    )?;
    assert_eq!(
        unknown.lines().next(),
        Some("--path `missing/**` matches no indexed file"),
        "{unknown}"
    );
    Ok(())
}

#[test]
fn a_grouped_route_shows_the_line_of_its_own_call() -> Result<()> {
    let csharp = "var auth = app.MapGroup(\"/auth\");\nauth.MapPost(\"/login\", () => \"a\");\nauth.MapPost(\"/logout\",\n    () => \"b\");\napp.MapGroup(\"/chained\")\n    .MapGet(\"/deep\", () => \"c\");\napp.MapGet(\"/plain\", () => \"d\");\n";
    let repo = indexed(&[("Program.cs", csharp.as_bytes())])?;
    let text = compact(repo.path())?;
    for row in [
        "  POST /auth/login : 2\n",
        "  POST /auth/logout : 3\n",
        "  GET /chained/deep : 6\n",
        "  GET /plain : 7",
    ] {
        assert!(text.contains(row), "{row:?} in\n{text}");
    }
    Ok(())
}

#[test]
fn every_fact_of_json_report_appears_in_compact_report() -> Result<()> {
    let csharp = "var group = app.MapGroup(\"/api\");\ngroup.MapMethods(\"/alerts\", new[] { \"GET\", \"HEAD\" }, () => \"a\");\ngroup.MapDelete(\"/alerts/{id}\", () => \"b\");\nbuilder.Services.AddSingleton<IStore, MemoryStore>();\n";
    let py = "from flask import Flask\napp = Flask(__name__)\n@app.route(\"/py\", methods=[\"GET\", \"POST\"])\ndef py(): pass\n";
    let repo = indexed(&[
        ("Program.cs", csharp.as_bytes()),
        ("web.py", py.as_bytes()),
        ("Dockerfile", b"FROM alpine\nEXPOSE 8080\n"),
    ])?;
    let json: Value = serde_json::from_str(&run_text(repo.path(), &["app", "--format", "json"])?)?;
    let text = compact(repo.path())?;
    let facts = json["facts"].as_array().context("json facts")?;
    assert!(!facts.is_empty());

    let mut expected = BTreeSet::new();
    for fact in facts {
        let path = fact["path"].as_str().context("path")?;
        // Each declaration stands on one line, where its range ends. A route range can start
        // earlier, at its group.
        let end = fact["byte_range"]["end"].as_u64().context("end")? as usize;
        let bytes = fs::read(repo.path().join(path))?;
        let line = 1 + bytes[..end - 1].iter().filter(|&&b| b == b'\n').count();
        expected.insert((
            fact["category"].as_str().context("category")?.to_owned(),
            fact["certainty"].as_str().context("certainty")?.to_owned(),
            fact["adapter_id"].as_str().context("adapter")?.to_owned(),
            path.to_owned(),
            fact["name"].as_str().context("name")?.to_owned(),
            fact["target"].as_str().map(str::to_owned),
            line,
        ));
    }
    assert_eq!(parse_compact_facts(&text)?, expected, "compact:\n{text}");
    Ok(())
}

type FactTuple = (
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    usize,
);

fn parse_compact_facts(text: &str) -> Result<BTreeSet<FactTuple>> {
    let mut out = BTreeSet::new();
    let mut section: Option<(String, String, String)> = None;
    let mut file: Option<String> = None;
    for line in text.lines().skip(1) {
        if let Some(body) = line.strip_prefix("  ") {
            let section = section.as_ref().context("section before row")?;
            let path = file.as_deref().context("file before row")?;
            parse_row(section, path, body, &mut out)?;
        } else if line.contains("  ") {
            let parts: Vec<_> = line.split("  ").collect();
            let cat = parts[0].split(' ').nth(1).context("section category")?;
            section = Some((cat.to_owned(), parts[1].to_owned(), parts[2].to_owned()));
            file = None;
        } else {
            file = Some(line.to_owned());
        }
    }
    Ok(out)
}

fn parse_row(
    (cat, cert, adapter): &(String, String, String),
    path: &str,
    body: &str,
    out: &mut BTreeSet<FactTuple>,
) -> Result<()> {
    let (left, lines_part) = body.rsplit_once(" : ").context("row lines")?;
    let lines: Vec<usize> = lines_part
        .split(", ")
        .map(|n| n.parse::<usize>().map_err(anyhow::Error::from))
        .collect::<Result<_>>()?;
    let mut record = |name: &str, target: Option<&str>| {
        for &line in &lines {
            out.insert((
                cat.clone(),
                cert.clone(),
                adapter.clone(),
                path.to_owned(),
                name.to_owned(),
                target.map(str::to_owned),
                line,
            ));
        }
    };
    if let Some((name, target)) = left.split_once(" -> ") {
        record(name, Some(target));
    } else if cat == "route" && left.contains(' ') {
        let (methods, name) = left.rsplit_once(' ').context("route methods")?;
        for method in methods.split(", ") {
            record(name, Some(method));
        }
    } else {
        record(left, None);
    }
    Ok(())
}

#[test]
fn php_laravel_and_yii_routes_show_full_url_and_handler() -> Result<()> {
    let repo = indexed(&[
        (
            "routes/api.php",
            br#"<?php
use Illuminate\Support\Facades\Route;
use App\Http\Controllers\PromotionCatalogController;
Route::prefix('v1')->group(function () {
    Route::get('promotions', [PromotionCatalogController::class, 'index']);
});
"#,
        ),
        (
            "routes/custom.php",
            b"<?php\nRoute::get('orphan', fn () => 1);\n",
        ),
        (
            "protected/modules/panel/PanelModule.php",
            b"<?php\nclass PanelModule extends CWebModule {}\n",
        ),
        (
            "protected/modules/panel/controllers/FeedbackController.php",
            b"<?php\nclass FeedbackController extends CController {\n    public function actionDetalle($id) {}\n}\n",
        ),
    ])?;
    let text = run_text(
        repo.path(),
        &["app", "--category", "route", "--format", "compact"],
    )?;
    for expected in [
        "GET /api/v1/promotions -> PromotionCatalogController::index : 5",
        "GET orphan -> closure : 2",
        "panel/feedback/detalle -> FeedbackController::actionDetalle : 3",
    ] {
        assert!(text.contains(expected), "missing `{expected}`:\n{text}");
    }
    Ok(())
}
