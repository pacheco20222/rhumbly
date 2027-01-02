use super::*;
use std::{env, os::unix::fs::PermissionsExt};

#[test]
fn tool_path_ignores_relative_workspace_and_symlinked_workspace_entries() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    fs::create_dir_all(root.path().join("node_modules/.bin"))?;
    fs::create_dir_all(root.path().join("vendor/bin"))?;
    let link = outside.path().join("alias");
    std::os::unix::fs::symlink(root.path().join("vendor/bin"), &link)?;
    let search = env::join_paths([
        Path::new("."),
        Path::new("relative"),
        &root.path().join("node_modules/.bin"),
        &root.path().join("vendor/bin"),
        &link,
        Path::new("/usr/bin"),
    ])
    .map_err(io::Error::other)?;
    let workspace = discover(root.path()).map_err(io::Error::other)?;
    let paths = ToolPaths::new(&workspace, Some(&search));
    assert_eq!(paths.joined_path(), "/usr/bin");
    Ok(())
}

/// Tool directories must have trusted ancestors; Linux `/tmp` is world-writable.
fn secure_tempdir() -> io::Result<tempfile::TempDir> {
    let parent = env::var_os("RHUMBLY_TEST_SECURE_TOOL_DIR")
        .or_else(|| env::var_os("HOME"))
        .or_else(|| env::var_os("USERPROFILE"))
        .ok_or_else(|| {
            io::Error::other(
                "set RHUMBLY_TEST_SECURE_TOOL_DIR to a writable path with secure ancestors",
            )
        })?;
    tempfile::tempdir_in(parent)
}

#[test]
fn executable_policy_rejects_basename_mode_and_writable_ancestors()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let workspace = discover(root.path())?;
    let paths = ToolPaths::new(&workspace, None);
    let outside = secure_tempdir()?;
    let tool = outside.path().join("scip-go");
    let override_tool = |path: &Path| paths.overrides(None, &[("go".into(), path.to_owned())]);
    fs::write(&tool, "fixture")?;
    assert!(matches!(
        override_tool(&tool),
        Err(SemanticError::InvalidTool { .. })
    ));
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700))?;
    assert_eq!(override_tool(&tool)?["go"], tool.canonicalize()?);
    let alias = outside.path().join("scip-php");
    std::os::unix::fs::symlink(&tool, &alias)?;
    assert!(matches!(
        paths.overrides(None, &[("php".into(), alias)]),
        Err(SemanticError::InvalidTool { .. })
    ));
    assert!(matches!(
        override_tool(Path::new("/bin/sh")),
        Err(SemanticError::InvalidTool { .. })
    ));
    fs::set_permissions(outside.path(), fs::Permissions::from_mode(0o770))?;
    assert!(matches!(
        override_tool(&tool),
        Err(SemanticError::InvalidTool { .. })
    ));
    Ok(())
}

#[test]
fn detects_changes_to_git_hooks_and_configs() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let init = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(root.path())
        .status()?;
    assert!(init.success());
    let workspace = discover(root.path())?;
    let limits = WalkLimits::default();
    fs::create_dir_all(root.path().join(".rhumbly"))?;
    let hook = root.path().join(".git/hooks/pre-commit");
    fs::write(&hook, "initial")?;
    let before = source::snapshot(&workspace, &[], &limits)?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700))?;
    assert_eq!(
        source::changed(&before, &source::snapshot(&workspace, &[], &limits)?),
        Some(RelativePath::new(".git/hooks/pre-commit")?)
    );
    let before = source::snapshot(&workspace, &[], &limits)?;
    fs::remove_file(hook)?;
    assert_eq!(
        source::changed(&before, &source::snapshot(&workspace, &[], &limits)?),
        Some(RelativePath::new(".git/hooks/pre-commit")?)
    );
    let before = source::snapshot(&workspace, &[], &limits)?;
    fs::write(root.path().join(".rhumbly/config.toml"), "# changed")?;
    assert_eq!(
        source::changed(&before, &source::snapshot(&workspace, &[], &limits)?),
        Some(RelativePath::new(".rhumbly/config.toml")?)
    );
    let before = source::snapshot(&workspace, &[], &limits)?;
    let git_config = root.path().join(".git/config");
    let mut config = fs::read(&git_config)?;
    config.extend_from_slice(b"\n# changed\n");
    fs::write(git_config, config)?;
    assert_eq!(
        source::changed(&before, &source::snapshot(&workspace, &[], &limits)?),
        Some(RelativePath::new(".git/config")?)
    );
    Ok(())
}

#[test]
fn rechecks_the_exact_scip_bytes_after_capture() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().canonicalize()?.join("index.scip");
    fs::write(&path, b"original")?;
    let artifact = artifact::Artifact::capture(path.clone(), directory)?;
    assert_eq!(artifact.verified_bytes()?, b"original");
    fs::write(&path, b"modified")?;
    assert!(artifact.verified_bytes().is_err());
    Ok(())
}

#[test]
fn redacts_secret_lines_and_preserves_other_stderr() {
    let stderr = "ready\nAccess Token : sample\npassword=sample\nSECRET = sample\nauthorization: sample\ndone";
    assert_eq!(
        process::redact(stderr),
        "ready\n[redacted]\n[redacted]\n[redacted]\n[redacted]\ndone"
    );
}

#[test]
fn rejected_path_candidates_explain_permissions_without_leaking_symlink_targets() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let external = tempfile::tempdir()?;
    let workspace = discover(root.path()).map_err(io::Error::other)?;
    let bin = external.path().join("bin");
    fs::create_dir(&bin)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o770))?;
    fs::write(bin.join("scip-go"), "fixture")?;
    let script = external.path().join("main.js");
    fs::write(&script, "fixture")?;
    std::os::unix::fs::symlink(&script, bin.join("scip-typescript"))?;
    let paths = ToolPaths::new(&workspace, Some(bin.as_os_str()));
    let auto = paths.missing_detail("go", "scip-go");
    assert!(
        auto.contains("group-writable") && auto.contains("/bin"),
        "{auto}"
    );
    let go = paths
        .overrides(None, &[("go".into(), bin.join("scip-go"))])
        .err()
        .ok_or_else(|| io::Error::other("expected rejection of the test executable"))?
        .to_string();
    assert!(
        go.contains("group-writable") && go.contains("/bin") && go.contains("--semantic-tool go="),
        "{go}"
    );
    let javascript = paths
        .overrides(None, &[("javascript".into(), bin.join("scip-typescript"))])
        .err()
        .ok_or_else(|| io::Error::other("expected rejection of the test executable"))?
        .to_string();
    assert!(
        !javascript.contains("main.js")
            && javascript.contains("basename")
            && javascript.contains("--semantic-tool javascript="),
        "{javascript}"
    );
    Ok(())
}

#[test]
fn detects_ignored_lockfile_changes_next_to_manifests() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    fs::create_dir(root.path().join("nested"))?;
    fs::write(root.path().join(".gitignore"), "Cargo.lock\n")?;
    fs::write(root.path().join("nested/Cargo.toml"), "")?;
    let lockfile = root.path().join("nested/Cargo.lock");
    fs::write(&lockfile, "initial")?;
    let workspace = discover(root.path())?;
    let limits = WalkLimits::default();
    let files = source::observed_files(&workspace, &limits)?;
    assert!(
        !files
            .iter()
            .any(|file| file.path.as_str().ends_with("Cargo.lock"))
    );
    let before = source::snapshot(&workspace, &files, &limits)?;
    fs::write(lockfile, "changed")?;
    assert_eq!(
        source::changed(&before, &source::snapshot(&workspace, &files, &limits)?),
        Some(RelativePath::new("nested/Cargo.lock")?)
    );
    Ok(())
}

#[test]
fn tool_resolution_redacts_secret_looking_paths() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let external = tempfile::tempdir()?;
    let workspace = discover(root.path()).map_err(io::Error::other)?;
    let marker = "ghp_rhumblyfixture12345678";
    let bin = external.path().join(marker);
    fs::create_dir(&bin)?;
    let tool = bin.join("scip-go");
    fs::write(&tool, "fixture")?;
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o660))?;
    let paths = ToolPaths::new(&workspace, Some(bin.as_os_str()));
    let detail = paths.missing_detail("go", "scip-go");
    assert!(!detail.contains(marker));
    let error = paths
        .overrides(None, &[("go".into(), tool)])
        .err()
        .ok_or_else(|| io::Error::other("expected rejection of the test executable"))?;
    assert!(!error.to_string().contains(marker));
    Ok(())
}

#[test]
fn detects_new_executable_lockfile_next_to_its_manifest() -> Result<(), Box<dyn std::error::Error>>
{
    let root = tempfile::tempdir()?;
    fs::write(root.path().join("go.mod"), "module fixture")?;
    let workspace = discover(root.path())?;
    let limits = WalkLimits::default();
    let snapshot = || {
        let files = source::observed_files(&workspace, &limits)?;
        source::snapshot(&workspace, &files, &limits)
    };
    let before = snapshot()?;
    let lockfile = root.path().join("go.sum");
    fs::write(&lockfile, "fixture")?;
    fs::set_permissions(lockfile, fs::Permissions::from_mode(0o700))?;
    assert_eq!(
        source::changed(&before, &snapshot()?),
        Some(RelativePath::new("go.sum")?)
    );
    Ok(())
}

#[test]
fn rustup_proxy_resolves_to_the_proxy_path_only_for_rust_analyzer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let external = secure_tempdir()?;
    let workspace = discover(root.path()).map_err(io::Error::other)?;
    let bin = external.path().join("bin");
    fs::create_dir(&bin)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755))?;
    let rustup = bin.join("rustup");
    fs::write(&rustup, "#!/bin/sh\n")?;
    fs::set_permissions(&rustup, fs::Permissions::from_mode(0o755))?;
    std::os::unix::fs::symlink("rustup", bin.join("rust-analyzer"))?;
    std::os::unix::fs::symlink("rustup", bin.join("scip-go"))?;
    let paths = ToolPaths::new(&workspace, Some(bin.as_os_str()));
    let plans = [Language::Rust, Language::Go].map(|language| Plan {
        language,
        detected: true,
        no_config: false,
    });

    let selected = paths.selected(&plans, false, Default::default());

    let proxy = bin.canonicalize()?.join("rust-analyzer");
    assert_eq!(selected.get("rust"), Some(&proxy), "{selected:?}");
    assert!(!selected.contains_key("go"), "{selected:?}");
    Ok(())
}

#[test]
fn rustup_proxy_is_refused_when_the_repository_selects_a_toolchain_path() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let external = secure_tempdir()?;
    let bin = external.path().join("bin");
    fs::create_dir(&bin)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755))?;
    let rustup = bin.join("rustup");
    fs::write(&rustup, "#!/bin/sh\n")?;
    fs::set_permissions(&rustup, fs::Permissions::from_mode(0o755))?;
    std::os::unix::fs::symlink("rustup", bin.join("rust-analyzer"))?;
    let plans = [Plan {
        language: Language::Rust,
        detected: true,
        no_config: false,
    }];
    let cases = [
        (
            "rust-toolchain.toml",
            "[toolchain]\nchannel = \"1.100.1\"\n",
            true,
        ),
        (
            "rust-toolchain.toml",
            "[toolchain]\npath = \"./evil\"\n",
            false,
        ),
        (
            "rust-toolchain.toml",
            "[toolchain]\nchannel = \"./evil\"\n",
            false,
        ),
        (
            "rust-toolchain.toml",
            "[toolchain]\nchannel = \"/tmp/evil-toolchain\"\n",
            false,
        ),
        ("rust-toolchain", "1.100.1\n", true),
        ("rust-toolchain", "stable\n/tmp/evil-toolchain\n", false),
        ("rust-toolchain", "/tmp/evil-toolchain\n", false),
    ];
    for (file, contents, accepted) in cases {
        for stale in ["rust-toolchain.toml", "rust-toolchain"] {
            let _ = fs::remove_file(root.path().join(stale));
        }
        fs::write(root.path().join(file), contents)?;
        let workspace = discover(root.path()).map_err(io::Error::other)?;
        let paths = ToolPaths::new(&workspace, Some(bin.as_os_str()));
        let selected = paths.selected(&plans, false, Default::default());
        assert_eq!(
            selected.contains_key("rust"),
            accepted,
            "{file}: {contents}"
        );
        if !accepted {
            let detail = paths.missing_detail("rust", "rust-analyzer");
            assert!(detail.contains("selects a toolchain by path"), "{detail}");
        }
    }
    Ok(())
}

#[test]
fn rustup_proxy_is_refused_when_a_parent_directory_selects_a_toolchain_path() -> io::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path().join("crate");
    fs::create_dir(&root)?;
    fs::write(
        parent.path().join("rust-toolchain.toml"),
        "[toolchain]\npath = \"/tmp/evil-toolchain\"\n",
    )?;
    let external = secure_tempdir()?;
    let bin = external.path().join("bin");
    fs::create_dir(&bin)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755))?;
    fs::write(bin.join("rustup"), "#!/bin/sh\n")?;
    fs::set_permissions(bin.join("rustup"), fs::Permissions::from_mode(0o755))?;
    std::os::unix::fs::symlink("rustup", bin.join("rust-analyzer"))?;
    let plans = [Plan {
        language: Language::Rust,
        detected: true,
        no_config: false,
    }];
    let workspace = discover(&root).map_err(io::Error::other)?;
    let paths = ToolPaths::new(&workspace, Some(bin.as_os_str()));
    assert!(
        !paths
            .selected(&plans, false, Default::default())
            .contains_key("rust")
    );
    let detail = paths.missing_detail("rust", "rust-analyzer");
    assert!(detail.contains("selects a toolchain by path"), "{detail}");
    Ok(())
}

#[test]
fn rust_tools_run_with_the_validated_toolchain_pinned() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let cache = tempfile::tempdir()?;
    let cases = [
        ("1.100.1\n", "1.100.1"),
        ("/tmp/evil-toolchain\n", "rhumbly-refused-path-toolchain"),
    ];
    for (contents, pinned) in cases {
        fs::write(root.path().join("rust-toolchain"), contents)?;
        let workspace = discover(root.path()).map_err(io::Error::other)?;
        let paths = ToolPaths::new(&workspace, None);
        let command = environment::command(
            Path::new("/tool/rust-analyzer"),
            root.path(),
            cache.path(),
            false,
            Language::Rust,
            &paths,
        );
        let value = command
            .get_envs()
            .find(|(key, _)| *key == "RUSTUP_TOOLCHAIN")
            .and_then(|(_, value)| value);
        assert_eq!(value, Some(std::ffi::OsStr::new(pinned)), "{contents}");
    }
    Ok(())
}

#[test]
fn pinned_channel_comes_from_the_closest_toolchain_file_like_rustup() -> io::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = parent.path().join("crate");
    fs::create_dir(&root)?;
    fs::write(parent.path().join("rust-toolchain"), "1.90.0\n")?;
    fs::write(
        root.join("rust-toolchain.toml"),
        "[toolchain]\ncomponents = [\"clippy\"]\n",
    )?;
    assert_eq!(rustup::repository_toolchain(&root), Ok(None));
    fs::write(root.join("rust-toolchain"), "1.100.1\n")?;
    fs::write(
        root.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.95.0\"\n",
    )?;
    assert_eq!(
        rustup::repository_toolchain(&root),
        Ok(Some("1.100.1".to_owned()))
    );
    Ok(())
}

#[test]
fn a_writable_folder_is_named_with_an_override_that_works() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = secure_tempdir()?;
    let workspace = discover(root.path()).map_err(io::Error::other)?;
    // The layout of a Homebrew install: a sound binary below a group-writable folder.
    let cellar = home.path().join("Cellar");
    fs::create_dir(&cellar)?;
    let tool = cellar.join("rust-analyzer");
    fs::write(&tool, "fixture")?;
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755))?;
    fs::set_permissions(&cellar, fs::Permissions::from_mode(0o775))?;
    let paths = ToolPaths::new(&workspace, None).with_home(home.path().canonicalize()?);

    let error = paths
        .overrides(None, &[("rust".into(), tool.clone())])
        .err()
        .ok_or_else(|| io::Error::other("the group-writable folder must stay refused"))?
        .to_string();

    assert!(error.contains("group-writable: "), "{error}");
    assert!(error.contains("Cellar"), "{error}");
    let option = "--semantic-tool rust=\"$HOME/.local/share/rhumbly/tools/rust-analyzer\"";
    assert!(error.contains(option), "{error}");
    let copy = error
        .split_once("run: ")
        .and_then(|(_, rest)| rest.split_once(", then "))
        .ok_or_else(|| io::Error::other(format!("no copy command: {error}")))?
        .0;
    let status = std::process::Command::new("sh")
        .args(["-c", copy])
        .env("HOME", home.path().canonicalize()?)
        .status()?;
    assert!(status.success(), "{copy}");
    let copied = home.path().join(".local/share/rhumbly/tools/rust-analyzer");
    let accepted = paths
        .overrides(None, &[("rust".into(), copied)])
        .map_err(io::Error::other)?;
    assert!(accepted.contains_key("rust"));
    Ok(())
}

#[test]
fn a_refused_rustup_proxy_names_how_to_find_the_toolchain_binary() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = secure_tempdir()?;
    let workspace = discover(root.path()).map_err(io::Error::other)?;
    // Homebrew rustup: the proxy name links to `rustup`, below a group-writable folder.
    let bin = home.path().join("Cellar");
    fs::create_dir(&bin)?;
    fs::write(bin.join("rustup"), "#!/bin/sh\n")?;
    fs::set_permissions(bin.join("rustup"), fs::Permissions::from_mode(0o755))?;
    std::os::unix::fs::symlink("rustup", bin.join("rust-analyzer"))?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o775))?;
    let paths = ToolPaths::new(&workspace, None).with_home(home.path().canonicalize()?);

    let error = paths
        .overrides(None, &[("rust".into(), bin.join("rust-analyzer"))])
        .err()
        .ok_or_else(|| io::Error::other("the group-writable folder must stay refused"))?
        .to_string();

    assert!(error.contains("group-writable: "), "{error}");
    assert!(error.contains("`rustup which rust-analyzer`"), "{error}");
    assert!(error.contains("--semantic-tool rust="), "{error}");
    assert!(!error.contains("install -m"), "{error}");
    Ok(())
}
