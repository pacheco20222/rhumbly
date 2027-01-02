use super::*;

const CSHARP: &str = "public class Example {}\n";
const CASES: &[(&str, fn())] = &[
    ("csharp_loaded", csharp_loaded),
    ("csharp_linked", csharp_linked),
    ("csharp_failed", csharp_failed),
    ("csharp_failed_silently", csharp_failed_silently),
    ("csharp_other_server", csharp_other_server),
    ("csharp_msbuild_env", csharp_msbuild_env),
    ("dotnet_runtime", dotnet_runtime),
    ("phpactor_cache", phpactor_cache),
];

pub(super) fn run(filter: &str) {
    for (name, test) in CASES {
        if filter.is_empty() || filter == *name {
            test();
        }
    }
}

fn csharp_document(mode: &str) -> (TempDir, LiveLspClient, RelativePath) {
    let (workspace, root, _) = setup_workspace();
    let path = RelativePath::new("src/Example.cs").expect("path");
    fs::create_dir_all(root.join("src")).expect("folder");
    fs::write(root.join(path.as_str()), CSHARP).expect("source");
    let mut client = LiveLspClient::spawn(LspClientConfig::new("csharp"), &mock_trust(mode), &root)
        .expect("start C# mock");
    client.did_open(&path, CSHARP).expect("open C# document");
    (workspace, client, path)
}

fn assert_reason(error: LspLiveError, reason: &str) {
    assert_eq!(
        serde_json::to_value(error.reason()).expect("serialize reason"),
        json!(reason),
        "{error}"
    );
}

fn csharp_loaded() {
    let (_workspace, mut client, path) = csharp_document("csharp_loaded");
    // Twice, as in a warm session: the check leaves nothing behind.
    for _ in 0..2 {
        let result = client.diagnostics(&path).expect("loaded project");
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    }
    let outcome = client
        .rename_preview(&path, "public class ".len(), "NewName", 50)
        .expect("rename rejected after load");
    assert!(outcome.rejected && outcome.preview.is_none());
    let probe = client.workspace_root().join("src/RhumblyLoadProbe.g.cs");
    assert!(!probe.exists(), "the check writes no file");
}

/// The folder belongs to no project, but a project elsewhere includes the file.
fn csharp_linked() {
    let (_workspace, mut client, path) = csharp_document("csharp_linked");
    for _ in 0..2 {
        // The mock fails unless its copy of the file is the original text again.
        let result = client.diagnostics(&path).expect("linked file");
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    }
}

/// The server reports errors of a project without its framework, not one it can judge.
fn csharp_failed() {
    let (_workspace, mut client, path) = csharp_document("csharp_failed");
    let error = client.diagnostics(&path).expect_err("unreliable report");
    assert_reason(error, "project_not_loaded");
    let error = client
        .rename_preview(&path, "public class ".len(), "NewName", 50)
        .expect_err("unreliable rename");
    assert_reason(error, "project_not_loaded");
}

fn csharp_failed_silently() {
    let (_workspace, mut client, path) = csharp_document("csharp_failed_silently");
    let error = client.diagnostics(&path).expect_err("empty report");
    assert_reason(error, "project_not_loaded");
}

fn csharp_other_server() {
    let (_workspace, mut client, path) = csharp_document("csharp_other_server");
    let result = client.diagnostics(&path).expect("no check");
    assert!(result.diagnostics.is_empty());
}

fn csharp_msbuild_env() {
    let (_workspace, root, _) = setup_workspace();
    if let Ok(ServerTrust::ExplicitlyApproved {
        allowlisted_env, ..
    }) =
        rhumbly_adapters::lsp_live::LspServerPreset::for_language(rhumbly_core::Language::CSharp)
            .approve(Some("env"), Vec::new(), &root)
    {
        assert!(
            allowlisted_env
                .iter()
                .any(|k| k == "DirectoryBuildPropsPath"),
            "preset must forward existing DirectoryBuildPropsPath: {allowlisted_env:?}"
        );
    }
    let path = RelativePath::new("src/Example.cs").expect("path");
    fs::create_dir_all(root.join("src")).expect("folder");
    fs::write(root.join(path.as_str()), CSHARP).expect("source");

    let mut first = LiveLspClient::spawn(
        LspClientConfig::new("csharp"),
        &mock_trust("csharp_msbuild_env"),
        &root,
    )
    .expect("start first C# mock");
    let mut second = LiveLspClient::spawn(
        LspClientConfig::new("csharp"),
        &mock_trust("csharp_msbuild_env"),
        &root,
    )
    .expect("start second C# mock");
    first.did_open(&path, CSHARP).expect("open first");
    second.did_open(&path, CSHARP).expect("open second");

    let env1: Value = serde_json::from_str(
        &first
            .hover(&path, 0)
            .expect("hover 1")
            .hover
            .expect("text 1")
            .text,
    )
    .expect("json 1");
    let env2: Value = serde_json::from_str(
        &second
            .hover(&path, 0)
            .expect("hover 2")
            .hover
            .expect("text 2")
            .text,
    )
    .expect("json 2");

    let props1 = std::path::PathBuf::from(env1["props"].as_str().expect("props1 set"));
    let obj1 = std::path::PathBuf::from(env1["obj"].as_str().expect("obj1 set"));
    let props2 = std::path::PathBuf::from(env2["props"].as_str().expect("props2 set"));
    let obj2 = std::path::PathBuf::from(env2["obj"].as_str().expect("obj2 set"));

    assert_ne!(
        props1, props2,
        "concurrent servers must not share props path"
    );
    assert_ne!(obj1, obj2, "concurrent servers must not share obj path");
    assert!(props1.is_file(), "props1 must exist while server lives");
    assert!(props2.is_file(), "props2 must exist while server lives");
    assert_eq!(props1.parent().map(|p| p.join("obj")), Some(obj1.clone()));

    let xml = fs::read_to_string(&props1).expect("read props1");
    assert!(xml.contains("GetDirectoryNameOfFileAbove"), "{xml}");
    assert!(xml.contains("$(RHUMBLY_MSBUILD_OBJ)"), "{xml}");
    assert!(xml.contains("DefaultItemExcludes"), "{xml}");
    assert!(
        !xml.contains(obj1.to_string_lossy().as_ref()),
        "no path in xml: {xml}"
    );

    first.shutdown().expect("shutdown first");
    assert!(!props1.exists(), "first private folder removed on shutdown");
    assert!(props2.is_file(), "second private folder still alive");
    second.shutdown().expect("shutdown second");
    assert!(
        !props2.exists(),
        "second private folder removed on shutdown"
    );
}

fn dotnet_runtime() {
    let (_workspace, root, _) = setup_workspace();
    let error = LiveLspClient::spawn(
        LspClientConfig::new("csharp"),
        &mock_trust("dotnet_runtime"),
        &root,
    )
    .err()
    .expect("server requires a runtime");
    assert_reason(error, "server_missing_runtime");
}

fn phpactor_cache() {
    let (_workspace, root, _) = setup_workspace();
    let path = RelativePath::new("Example.php").expect("path");
    let source = "<?php class Example {}\n";
    fs::write(root.join(path.as_str()), source).expect("source");
    let mut client = LiveLspClient::spawn(
        LspClientConfig::new("php"),
        &mock_trust("phpactor_cache"),
        &root,
    )
    .expect("start Phpactor mock");
    client.did_open(&path, source).expect("open PHP document");
    let error = client
        .document_symbols(&path)
        .expect_err("Phpactor cache error is unavailable");
    assert!(!error.to_string().contains("/private/cache"));
    assert_reason(error, "server_cache_unwritable");
}

pub(super) fn run_server(case: &str) -> bool {
    if !CASES.iter().any(|(name, _)| *name == case) {
        return false;
    }
    if case == "dotnet_runtime" {
        eprintln!("You must install or update .NET to run this application.");
        std::process::exit(1);
    }
    let mut reader = BufReader::new(io::stdin().lock());
    let mut writer = BufWriter::new(io::stdout().lock());
    let limits = LspLimits::default();
    let mut send = |message| write_frame(&mut writer, &message, &limits).expect("mock reply");
    let mut text = String::new();
    while let Ok(Some(message)) = read_frame(&mut reader, &limits) {
        let id = &message["id"];
        let result = match message["method"].as_str() {
            Some("initialize") => initialize(case),
            Some("initialized" | "textDocument/didClose") => continue,
            Some("textDocument/didOpen") => {
                send_project_status(case, &mut send);
                continue;
            }
            Some("textDocument/documentSymbol") if case == "phpactor_cache" => {
                send(json!({
                    "jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":concat!(
                        "Exception [RuntimeException] Dirty index file path ",
                        "\"/private/cache/index.dirty\" cannot be created at ",
                        "phar:///mock/phpactor.phar/lib/Indexer/Model/FileListProvider/DirtyFileListProvider.php#38",
                    )}
                }));
                continue;
            }
            Some("textDocument/didChange") => {
                let change = &message["params"]["contentChanges"][0]["text"];
                text = change.as_str().expect("full text").to_owned();
                continue;
            }
            Some("textDocument/diagnostic") => diagnostics(case, &message["params"], &text),
            Some("textDocument/hover") if case == "csharp_msbuild_env" => json!({
                "contents": json!({
                    "props": env::var("DirectoryBuildPropsPath").ok(),
                    "obj": env::var("RHUMBLY_MSBUILD_OBJ").ok(),
                }).to_string()
            }),
            Some("textDocument/rename" | "shutdown") => Value::Null,
            Some("exit") => break,
            method => unreachable!("unexpected mock method {method:?}"),
        };
        send(json!({"jsonrpc":"2.0","id":id,"result":result}));
    }
    true
}

/// What csharp-ls 0.30 answers, also for a document that exists only in memory.
fn diagnostics(case: &str, params: &Value, text: &str) -> Value {
    let uri = params["textDocument"]["uri"].as_str().expect("URI");
    let probe = uri.ends_with("/src/RhumblyLoadProbe.g.cs");
    assert!(!probe || case != "csharp_other_server", "unexpected check");
    let inside = text.find("class RhumblyLoadProbe");
    let line = inside.map_or(0, |at| text[..at].matches('\n').count());
    let code = match (case, probe) {
        ("csharp_loaded", true) => "CS0029",
        ("csharp_linked", false) if inside.is_some() => "CS0029",
        ("csharp_failed", _) => "CS0518",
        _ => return json!({"kind":"full","items":[]}),
    };
    json!({"kind":"full","items":[{"code":code,"severity":1,"message":"error",
        "range":{"start":{"line":line,"character":0},"end":{"line":line,"character":5}}}]})
}

fn initialize(case: &str) -> Value {
    let name = match case {
        "phpactor_cache" => "phpactor/phpactor",
        "csharp_other_server" => "another-csharp-server",
        _ => "csharp-ls",
    };
    json!({"capabilities":{"renameProvider":true,"diagnosticProvider":{},"documentSymbolProvider":true,"hoverProvider":true},
        "serverInfo":{"name":name}})
}

fn send_project_status(case: &str, send: &mut impl FnMut(Value)) {
    if case.starts_with("csharp_") {
        for value in [
            json!({"kind":"begin","title":"Load project"}),
            json!({"kind":"end","message":"Loaded 1"}),
        ] {
            send(
                json!({"jsonrpc":"2.0","method":"$/progress","params":{"token":"load","value":value}}),
            );
        }
    }
}
