#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

//! Live `csharp-ls` verification that MSBuild intermediate outputs (`obj/`) are redirected
//! away from the workspace for projects with `Directory.Build.props`, a NuGet package reference,
//! and a project reference, both before and after `dotnet restore`.

use rhumbly_adapters::lsp_live::{LiveLspClient, LspClientConfig, LspDiagnostic, LspServerPreset};
use rhumbly_core::RelativePath;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tempfile::TempDir;

fn detect_tfm() -> Option<String> {
    let output = Command::new("dotnet").arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let version = String::from_utf8_lossy(&output.stdout);
    let major: u32 = version.trim().split('.').next()?.parse().ok()?;
    Some(format!("net{major}.0"))
}

fn build_local_package(feed_root: &Path, tfm: &str) -> Option<PathBuf> {
    let src = feed_root.join("pkg-src");
    let out = feed_root.join("packages");
    fs::create_dir_all(&src).expect("create pkg src");
    fs::create_dir_all(&out).expect("create pkg out");
    fs::write(
        src.join("TinyPkg.csproj"),
        format!(
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup>\
             <TargetFramework>{tfm}</TargetFramework>\
             <Version>1.0.0</Version>\
             </PropertyGroup></Project>\n"
        ),
    )
    .expect("write TinyPkg.csproj");
    fs::write(
        src.join("TinyMath.cs"),
        "namespace TinyPkg;\npublic static class TinyMath { public static int Inc(int x) => x + 1; }\n",
    )
    .expect("write TinyMath.cs");
    let status = Command::new("dotnet")
        .args([
            "pack",
            "-c",
            "Release",
            "--nologo",
            "-nodeReuse:false",
            "-p:UseSharedCompilation=false",
            "-o",
        ])
        .arg(&out)
        .env("DOTNET_CLI_HOME", feed_root)
        .env("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", "1")
        .current_dir(&src)
        .status()
        .ok()?;
    status.success().then_some(out)
}

/// The user's NuGet cache, used offline: the server's SDK can need targeting packs from it.
fn user_package_cache() -> PathBuf {
    std::env::var_os("NUGET_PACKAGES").map_or_else(
        || PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".nuget/packages"),
        PathBuf::from,
    )
}

fn write_solution_fixture(root: &Path, packages_dir: &Path, cache_dir: &Path, tfm: &str) {
    fs::write(
        root.join("nuget.config"),
        format!(
            "<configuration>\n\
               <config><add key=\"globalPackagesFolder\" value=\"{}\" /></config>\n\
               <packageSources><clear /><add key=\"local\" value=\"{}\" />\
                 <add key=\"user-cache\" value=\"{}\" /></packageSources>\n\
             </configuration>\n",
            cache_dir.display(),
            packages_dir.display(),
            user_package_cache().display(),
        ),
    )
    .expect("write nuget.config");
    fs::write(
        root.join("Directory.Build.props"),
        "<Project><PropertyGroup>\
         <DefineConstants>$(DefineConstants);RHUMBLY_USER_PROPS_ACTIVE</DefineConstants>\
         </PropertyGroup></Project>\n",
    )
    .expect("write Directory.Build.props");

    fs::create_dir_all(root.join("Lib")).expect("create Lib");
    fs::write(
        root.join("Lib/Lib.csproj"),
        format!(
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup>\
             <TargetFramework>{tfm}</TargetFramework><ImplicitUsings>enable</ImplicitUsings>\
             </PropertyGroup></Project>\n"
        ),
    )
    .expect("write Lib.csproj");
    fs::write(
        root.join("Lib/Greeter.cs"),
        "namespace Lib;\npublic static class Greeter { public static int Base() => 41; }\n",
    )
    .expect("write Greeter.cs");

    fs::create_dir_all(root.join("App")).expect("create App");
    fs::write(
        root.join("App/App.csproj"),
        format!(
            "<Project Sdk=\"Microsoft.NET.Sdk\">\n\
               <PropertyGroup><TargetFramework>{tfm}</TargetFramework><ImplicitUsings>enable</ImplicitUsings></PropertyGroup>\n\
               <ItemGroup>\n\
                 <ProjectReference Include=\"../Lib/Lib.csproj\" />\n\
                 <PackageReference Include=\"TinyPkg\" Version=\"1.0.0\" />\n\
               </ItemGroup>\n\
             </Project>\n"
        ),
    )
    .expect("write App.csproj");
    fs::write(
        root.join("App/Program.cs"),
        concat!(
            "namespace App;\n",
            "#if !RHUMBLY_USER_PROPS_ACTIVE\n",
            "#error UserDirectoryBuildPropsDidNotLoad\n",
            "#endif\n",
            "public static class Program {\n",
            "    public static int Good() => TinyPkg.TinyMath.Inc(Lib.Greeter.Base());\n",
            "    public static int Broken() { int bad = \"wrong\"; return bad; }\n",
            "}\n",
        ),
    )
    .expect("write Program.cs");
}

fn snapshot_tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    if !dir.exists() {
        return files;
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in fs::read_dir(&current).expect("read_dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.insert(path.clone(), fs::read(&path).expect("read obj file"));
            }
        }
    }
    files
}

fn run_diagnostics(root: &Path, rel: &RelativePath, source: &str) -> Vec<LspDiagnostic> {
    let trust = LspServerPreset::for_path(rel)
        .approve(None, Vec::new(), root)
        .expect("approve csharp-ls");
    let mut config = LspClientConfig::new("csharp");
    config.limits.request_timeout = Duration::from_secs(45);
    let mut client = LiveLspClient::spawn(config, &trust, root).expect("spawn csharp-ls");
    client.sync_document(rel, source).expect("sync Program.cs");
    let report = client.diagnostics(rel).expect("csharp-ls diagnostics");
    client.shutdown().expect("shutdown csharp-ls");
    report.diagnostics
}

#[test]
fn real_csharp_ls_redirects_obj_whether_restored_or_not() {
    let workspace = TempDir::new().expect("workspace tempdir");
    let root = workspace.path();
    let rel = RelativePath::new("App/Program.cs").expect("rel path");
    if LspServerPreset::for_path(&rel)
        .approve(None, Vec::new(), root)
        .is_err()
    {
        eprintln!("skipping csharp-ls obj redirection test: csharp-ls not on PATH");
        return;
    }
    let Some(tfm) = detect_tfm() else {
        eprintln!("skipping csharp-ls obj redirection test: dotnet not on PATH");
        return;
    };
    let feed = TempDir::new().expect("feed tempdir");
    let packages_dir = build_local_package(feed.path(), &tfm)
        .expect("dotnet pack builds the local fixture package");
    let cache_dir = feed.path().join("global-packages");
    write_solution_fixture(root, &packages_dir, &cache_dir, &tfm);
    let source = fs::read_to_string(root.join(rel.as_str())).expect("read Program.cs");

    // 1. Project was NOT restored before: workspace obj/ must stay absent.
    let unrestored = run_diagnostics(root, &rel, &source);
    assert!(
        !root.join("App/obj").exists(),
        "App/obj created before restore"
    );
    assert!(
        !root.join("Lib/obj").exists(),
        "Lib/obj created before restore"
    );
    assert!(
        unrestored
            .iter()
            .any(|d| d.code.as_deref() == Some("CS0029")),
        "expected CS0029 from loaded project, got: {unrestored:?}"
    );
    assert!(
        !unrestored
            .iter()
            .any(|d| d.message.contains("UserDirectoryBuildPropsDidNotLoad")),
        "user Directory.Build.props did not load: {unrestored:?}"
    );

    // 2. Project WAS restored before: workspace obj/ files must remain byte-identical.
    let restore = Command::new("dotnet")
        .args([
            "restore",
            "App/App.csproj",
            "--nologo",
            "--disable-build-servers",
        ])
        .env("DOTNET_CLI_HOME", feed.path())
        .env("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", "1")
        .current_dir(root)
        .status()
        .expect("run dotnet restore");
    assert!(restore.success(), "dotnet restore failed");
    let before_app = snapshot_tree(&root.join("App/obj"));
    let before_lib = snapshot_tree(&root.join("Lib/obj"));
    assert!(
        !before_app.is_empty(),
        "dotnet restore must populate App/obj"
    );

    let restored = run_diagnostics(root, &rel, &source);
    assert_eq!(
        snapshot_tree(&root.join("App/obj")),
        before_app,
        "App/obj modified"
    );
    assert_eq!(
        snapshot_tree(&root.join("Lib/obj")),
        before_lib,
        "Lib/obj modified"
    );
    let codes = |items: &[LspDiagnostic]| -> Vec<_> {
        items
            .iter()
            .map(|d| (d.code.clone(), d.location.byte_range))
            .collect()
    };
    assert_eq!(
        codes(&unrestored),
        codes(&restored),
        "diagnostics differed after restore"
    );
}
