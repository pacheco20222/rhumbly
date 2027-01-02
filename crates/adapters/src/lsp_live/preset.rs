//! Platform-local executable resolution for supported language server presets.

use super::{
    LspLiveError, ServerTrust, trust::validate_executable, uri::canonicalize_workspace_root,
};
use rhumbly_core::{Language, RelativePath};
use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

pub(super) struct ResolvedProgram {
    pub(super) executable: PathBuf,
    pub(super) preserved: PathBuf,
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(super) arg0: Option<OsString>,
}

/// Default server executable and arguments for an Rhumbly language.
#[derive(Clone, Copy, Debug)]
pub struct LspServerPreset {
    /// Document language identifier.
    pub language_id: &'static str,
    /// Default executable, if the language is recognized.
    pub command: Option<&'static str>,
    /// Default arguments.
    pub args: &'static [&'static str],
}

impl LspServerPreset {
    /// Resolves the alternate PHP rename server after an approved default reports no support.
    pub fn php_rename_fallback(
        self,
        selected_server: Option<&str>,
        workspace_root: &Path,
    ) -> Result<Option<ServerTrust>, LspLiveError> {
        if self.command != Some("intelephense") || selected_server.is_some() {
            return Ok(None);
        }
        match self.approve(Some("phpactor"), Vec::new(), workspace_root) {
            Ok(trust) => Ok(Some(trust)),
            Err(LspLiveError::InvalidExecutable(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Selects a server preset for a known Rhumbly language.
    pub fn for_language(language: Language) -> Self {
        let (command, stdio) = command_for_language(Some(language));
        Self {
            language_id: language.as_str(),
            command,
            args: if stdio { &["--stdio"] } else { &[] },
        }
    }

    /// Selects a language by file extension. Unknown extensions require an override.
    pub fn for_path(path: &RelativePath) -> Self {
        let language = Language::for_path(path);
        let (command, stdio) = command_for_language(language);
        let extension = Path::new(path.as_str())
            .extension()
            .and_then(|extension| extension.to_str());
        let language_id = match extension.map(str::to_ascii_lowercase).as_deref() {
            Some("tsx") => "typescriptreact",
            Some("jsx") => "javascriptreact",
            _ => language.map_or("plaintext", Language::as_str),
        };
        Self {
            language_id,
            command,
            args: if stdio { &["--stdio"] } else { &[] },
        }
    }

    /// Resolves an explicitly approved server. Call only after obtaining user trust.
    pub fn approve(
        self,
        server: Option<&str>,
        mut args: Vec<String>,
        workspace_root: &Path,
    ) -> Result<ServerTrust, LspLiveError> {
        let command = server
            .or(self.command)
            .ok_or(LspLiveError::InvalidExecutable(
                "no server preset for this file extension; provide a server override",
            ))?;
        let program = resolve_program(
            Path::new(command),
            &canonicalize_workspace_root(workspace_root)?,
        )?;
        if args.is_empty() {
            let defaults = server.map_or(self.args, alternative_arguments);
            args.extend(defaults.iter().map(|arg| (*arg).to_owned()));
        }
        let command = program
            .preserved
            .to_str()
            .ok_or(LspLiveError::InvalidExecutable("non-UTF-8 executable path"))?
            .to_owned();
        Ok(ServerTrust::ExplicitlyApproved {
            command,
            args,
            allowlisted_env: [
                "PATH",
                "HOME",
                "USERPROFILE",
                "SystemRoot",
                "TMPDIR",
                "TEMP",
                "CARGO_HOME",
                "RUSTUP_HOME",
                "GOPATH",
                "GOMODCACHE",
                "GOROOT",
                "GOCACHE",
                "DOTNET_ROOT",
                "NUGET_PACKAGES",
                "DirectoryBuildPropsPath",
                "NODE_PATH",
                "VIRTUAL_ENV",
                "XDG_CACHE_HOME",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        })
    }
}

fn command_for_language(language: Option<Language>) -> (Option<&'static str>, bool) {
    match language {
        Some(Language::Rust) => (Some("rust-analyzer"), false),
        Some(Language::Go) => (Some("gopls"), false),
        Some(Language::TypeScript | Language::JavaScript) => {
            (Some("typescript-language-server"), true)
        }
        Some(Language::Python) => (Some("pyright-langserver"), true),
        Some(Language::CSharp) => (Some("csharp-ls"), false),
        Some(Language::Php) => (Some("intelephense"), true),
        None => (None, false),
    }
}

/// Launch arguments of supported servers that are selected by name instead of by preset.
fn alternative_arguments(server: &str) -> &'static [&'static str] {
    match Path::new(server).file_stem().and_then(|name| name.to_str()) {
        Some("phpactor") => &["language-server"],
        _ => &[],
    }
}

pub(super) fn resolve_program(
    program: &Path,
    canonical_root: &Path,
) -> Result<ResolvedProgram, LspLiveError> {
    let resolved = if program.is_absolute() {
        is_executable(program).then(|| program.to_owned())
    } else if program.file_name() != Some(program.as_os_str()) {
        return Err(LspLiveError::InvalidExecutable(
            "use an absolute executable path or a bare program name",
        ));
    } else {
        env::var_os("PATH").and_then(|paths| {
            env::split_paths(&paths)
                .filter(|dir| dir.is_absolute())
                .find_map(|dir| {
                    let candidate = dir.join(program);
                    if is_executable(&candidate) {
                        return Some(candidate);
                    }
                    #[cfg(windows)]
                    {
                        let candidate = candidate.with_extension("exe");
                        if is_executable(&candidate) {
                            return Some(candidate);
                        }
                    }
                    None
                })
        })
    };
    let candidate = resolved.ok_or(LspLiveError::InvalidExecutable(
        "language server not found or not executable",
    ))?;
    let canonical = candidate.canonicalize()?;
    validate_executable(&canonical)?;
    validate_executable(&candidate)?;
    validate_executable(program)?;
    if canonical.starts_with(canonical_root) {
        return Err(LspLiveError::InvalidExecutable(
            "language server executable must be outside the workspace",
        ));
    }
    if canonical.file_name() == candidate.file_name() {
        return Ok(ResolvedProgram {
            executable: canonical.clone(),
            preserved: canonical,
            arg0: None,
        });
    }
    // Preserve symlink basename via `arg0` for multi-call dispatchers like rustup
    // (`rust-analyzer -> rustup`), while executing the canonical target directly so a
    // symlink swap after resolution cannot redirect execve.
    let parent = candidate
        .parent()
        .ok_or(LspLiveError::InvalidExecutable(
            "executable path must have a parent directory",
        ))?
        .canonicalize()?;
    if parent.starts_with(canonical_root) {
        return Err(LspLiveError::InvalidExecutable(
            "language server executable must be outside the workspace",
        ));
    }
    let file_name = candidate
        .file_name()
        .ok_or(LspLiveError::InvalidExecutable(
            "executable path must have a valid file name",
        ))?;
    Ok(ResolvedProgram {
        executable: canonical,
        preserved: parent.join(file_name),
        arg0: Some(file_name.to_os_string()),
    })
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    metadata.is_file()
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn selects_language_executable_and_arguments_from_extension() {
        let cases: &[(&str, &str, &str, &[&str])] = &[
            ("rs", "rust", "rust-analyzer", &[]),
            ("go", "go", "gopls", &[]),
            (
                "ts",
                "typescript",
                "typescript-language-server",
                &["--stdio"],
            ),
            (
                "tsx",
                "typescriptreact",
                "typescript-language-server",
                &["--stdio"],
            ),
            (
                "js",
                "javascript",
                "typescript-language-server",
                &["--stdio"],
            ),
            (
                "jsx",
                "javascriptreact",
                "typescript-language-server",
                &["--stdio"],
            ),
            ("py", "python", "pyright-langserver", &["--stdio"]),
            ("cs", "csharp", "csharp-ls", &[]),
            ("php", "php", "intelephense", &["--stdio"]),
        ];
        for &(extension, language_id, command, args) in cases {
            let path = RelativePath::new(format!("file.{extension}")).expect("relative path");
            let preset = LspServerPreset::for_path(&path);
            assert_eq!(
                (preset.language_id, preset.command, preset.args),
                (language_id, Some(command), args)
            );
        }
    }

    #[test]
    fn unknown_extension_requires_an_override() {
        let root = tempfile::tempdir().expect("workspace");
        let path = RelativePath::new("file.unknown").expect("relative path");
        let preset = LspServerPreset::for_path(&path);
        assert_eq!(preset.language_id, "plaintext");
        assert!(matches!(
            preset.approve(None, vec![], root.path()),
            Err(LspLiveError::InvalidExecutable(
                "no server preset for this file extension; provide a server override"
            ))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn bare_override_resolves_on_path_and_does_not_inherit_preset_arguments() {
        let root = tempfile::tempdir().expect("workspace");
        let path = RelativePath::new("file.ts").expect("relative path");
        let approved = LspServerPreset::for_path(&path)
            .approve(Some("env"), vec![], root.path())
            .expect("resolve env on PATH");
        let ServerTrust::ExplicitlyApproved { command, args, .. } = approved else {
            panic!("expected approved server");
        };
        assert_eq!(
            Path::new(&command).canonicalize().expect("canonical path"),
            Path::new(&command)
        );
        assert_eq!(Path::new(&command).file_name(), Some("env".as_ref()));
        assert!(args.is_empty());
    }

    #[test]
    fn supported_alternative_servers_have_launch_arguments() {
        assert_eq!(alternative_arguments("phpactor"), ["language-server"]);
        assert_eq!(
            alternative_arguments("/tools/bin/phpactor"),
            ["language-server"]
        );
        assert!(alternative_arguments("intelephense").is_empty());
    }

    #[test]
    fn rejects_relative_paths_and_executables_inside_workspace() {
        let outer = tempfile::tempdir().expect("fixture directory");
        let root = outer.path().join("workspace");
        std::fs::create_dir(&root).expect("workspace");
        let executable = root.join("test-server");
        std::fs::copy(env::current_exe().expect("test executable"), &executable)
            .expect("copy test executable");
        let path = RelativePath::new("file.rs").expect("relative path");
        let preset = LspServerPreset::for_path(&path);
        assert!(matches!(
            preset.approve(Some("./test-server"), vec![], &root),
            Err(LspLiveError::InvalidExecutable(
                "use an absolute executable path or a bare program name"
            ))
        ));
        assert!(matches!(
            preset.approve(executable.to_str(), vec![], &root),
            Err(LspLiveError::InvalidExecutable(
                "language server executable must be outside the workspace"
            ))
        ));
        let direct_trust = ServerTrust::ExplicitlyApproved {
            command: executable.to_str().expect("UTF-8 path").to_owned(),
            args: vec![],
            allowlisted_env: vec![],
        };
        assert!(matches!(
            super::super::trust::build_command(
                &direct_trust,
                &root.canonicalize().expect("canonical workspace")
            ),
            Err(LspLiveError::InvalidExecutable(
                "language server executable must be outside the workspace"
            ))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_shell_symlink_with_non_shell_name() {
        let outer = tempfile::tempdir().expect("fixture directory");
        let root = outer.path().join("workspace");
        std::fs::create_dir(&root).expect("workspace");
        let alias = outer.path().join("test-server");
        std::os::unix::fs::symlink("/bin/sh", &alias).expect("shell alias");
        let path = RelativePath::new("file.rs").expect("relative path");
        assert!(matches!(
            LspServerPreset::for_path(&path).approve(alias.to_str(), vec![], &root),
            Err(LspLiveError::InvalidExecutable(
                "shell executables are forbidden"
            ))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_dispatcher_executes_canonical_target_with_symlink_arg0() {
        let outer = tempfile::tempdir().expect("fixture directory");
        let root = outer.path().join("workspace");
        std::fs::create_dir(&root).expect("workspace");
        let canonical_root = root.canonicalize().expect("canonical workspace");

        let real_target = outer.path().join("real-dispatcher");
        std::fs::copy(env::current_exe().expect("test executable"), &real_target)
            .expect("copy test executable");
        let canonical_target = real_target.canonicalize().expect("canonical target");
        let symlink = outer.path().join("my-lsp-alias");
        std::os::unix::fs::symlink(&real_target, &symlink).expect("symlink");

        let resolved = resolve_program(&symlink, &canonical_root).expect("resolve symlink");
        assert_eq!(resolved.executable, canonical_target);
        assert_eq!(resolved.arg0.as_deref(), Some("my-lsp-alias".as_ref()));

        let path = RelativePath::new("file.rs").expect("relative path");
        let trust = LspServerPreset::for_path(&path)
            .approve(symlink.to_str(), vec![], &root)
            .expect("approve symlink");
        let cmd = super::super::trust::build_command(&trust, &canonical_root)
            .expect("build command from symlink trust");
        assert_eq!(cmd.get_program(), canonical_target.as_os_str());
    }
}
