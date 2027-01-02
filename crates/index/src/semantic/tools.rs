use super::{SemanticError, plan::Plan, process::redact, rustup, tool_copy};
use rhumbly_core::Language;
use rhumbly_workspace::{Workspace, WorkspaceKind};
use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
};

pub(super) struct ToolPaths<'a> {
    workspace: &'a Workspace,
    search: Vec<PathBuf>,
    requested: Vec<PathBuf>,
    /// Where an override can be copied, and the prefix that messages shorten.
    home: Option<PathBuf>,
}

impl<'a> ToolPaths<'a> {
    pub fn new(workspace: &'a Workspace, path: Option<&OsStr>) -> Self {
        let mut paths = Self {
            workspace,
            search: Vec::new(),
            requested: path.into_iter().flat_map(env::split_paths).collect(),
            home: env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|home| home.is_absolute()),
        };
        paths.search = paths
            .requested
            .iter()
            .filter_map(|entry| paths.search_directory(entry))
            .collect();
        paths
    }

    #[cfg(test)]
    pub fn with_home(mut self, home: PathBuf) -> Self {
        self.home = Some(home);
        self
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace.root
    }

    pub fn outside(&self, path: &Path) -> bool {
        !path.starts_with(&self.workspace.root)
            && !git_common(self.workspace).is_some_and(|git| path.starts_with(git))
            && !path.starts_with(self.workspace.index_dir())
    }

    fn search_directory(&self, path: &Path) -> Option<PathBuf> {
        let canonical = self.external_path(path)?;
        (canonical.is_dir() && check_trusted_chain(&canonical).is_ok()).then_some(canonical)
    }

    fn external_path(&self, path: &Path) -> Option<PathBuf> {
        if !path.is_absolute() || !self.outside(path) {
            return None;
        }
        let canonical = path.canonicalize().ok()?;
        self.outside(&canonical).then_some(canonical)
    }

    pub fn joined_path(&self) -> OsString {
        join_search(self.search.iter().map(PathBuf::as_path))
    }

    /// Returns the trusted, canonical .NET root and a PATH that resolves `dotnet` there
    /// first, so the SDK the indexer shells out to matches the runtime that hosts it.
    pub fn dotnet_path(&self, dotnet_root: Option<&Path>) -> (Option<PathBuf>, OsString) {
        let root = dotnet_root.and_then(|path| self.search_directory(path));
        let path = join_search(
            root.as_deref()
                .into_iter()
                .chain(self.search.iter().map(PathBuf::as_path)),
        );
        (root, path)
    }

    pub fn rust_path(&self, cargo: Option<&Path>, toolchain: Option<&Path>) -> OsString {
        let cargo = cargo.and_then(|path| self.search_directory(path));
        join_search(
            toolchain
                .into_iter()
                .chain(cargo.as_deref())
                .chain(self.search.iter().map(PathBuf::as_path)),
        )
    }

    fn validate(&self, name: &str, path: &Path) -> Result<PathBuf, String> {
        if path.file_name() != Some(OsStr::new(name)) {
            return Err(format!("provided basename must be {name:?}"));
        }
        let canonical = self.external_path(path).ok_or_else(|| {
            "path must resolve to an existing absolute path outside the workspace and its Git and Rhumbly directories".to_owned()
        })?;
        let proxy = rustup::is_proxy(name, &canonical);
        if canonical.file_name() != Some(OsStr::new(name)) && !proxy {
            return Err(format!("resolved target must have basename {name:?}"));
        }
        check_trusted_chain(&canonical)?;
        if !executable(&canonical) {
            return Err("resolved target must be a regular file with an execute bit".to_owned());
        }
        if proxy {
            // rustup dispatches on the name it was invoked as, so run the proxy path;
            // its directory must be as trusted as the rustup binary it points to.
            let proxy = rustup::normalized_proxy(path, name)?;
            check_trusted_chain(proxy.parent().ok_or("proxy path has no parent")?)?;
            rustup::repository_toolchain(&self.workspace.root)?;
            return Ok(proxy);
        }
        Ok(canonical)
    }

    fn resolve(&self, name: &str) -> Option<PathBuf> {
        self.search
            .iter()
            .find_map(|entry| self.validate(name, &entry.join(name)).ok())
    }

    pub fn missing_detail(&self, key: &str, name: &str) -> String {
        for directory in &self.requested {
            let candidate = directory.join(name);
            if candidate.symlink_metadata().is_err() {
                continue;
            }
            let reason = self.validate(name, &candidate).err().or_else(|| {
                let directory = self.external_path(directory)?;
                check_trusted_chain(&directory).err()
            });
            if let Some(reason) = reason {
                let guidance = self.guidance(key, name, &candidate);
                let candidate = diagnostic_path(&candidate);
                return redact(&format!(
                    "rejected semantic tool {candidate:?}: {reason}; {guidance}"
                ));
            }
        }
        redact(&format!(
            "{name} was not found on the trusted PATH; {}",
            override_guidance(key, name)
        ))
    }

    /// How to get past a refused candidate: a copy that only the user can write when the
    /// permissions of its folders are the problem, else the general advice.
    fn guidance(&self, key: &str, name: &str, candidate: &Path) -> String {
        self.external_path(candidate)
            .zip(self.home.as_deref())
            .and_then(|(source, home)| tool_copy::hint(key, name, &source, home))
            .unwrap_or_else(|| override_guidance(key, name))
    }

    pub fn overrides(
        &self,
        config: Option<&Path>,
        cli: &[(String, PathBuf)],
    ) -> Result<BTreeMap<String, PathBuf>, SemanticError> {
        let mut entries = self.user_overrides(config)?;
        entries.extend(cli.iter().cloned());
        entries
            .into_iter()
            .map(|(key, path)| {
                let result = tool_name(&key)
                    .ok_or_else(|| "unknown tool key".to_owned())
                    .and_then(|name| {
                        self.validate(name, &path).map_err(|reason| {
                            format!("{reason}; {}", self.guidance(&key, name, &path))
                        })
                    });
                match result {
                    Ok(canonical) => Ok((key, canonical)),
                    Err(reason) => {
                        let path = diagnostic_path(&path);
                        let detail = redact(&format!(
                            "invalid semantic tool {key:?} at {path:?}: {reason}"
                        ));
                        Err(SemanticError::InvalidTool { detail })
                    }
                }
            })
            .collect()
    }

    fn user_overrides(
        &self,
        config: Option<&Path>,
    ) -> Result<BTreeMap<String, PathBuf>, SemanticError> {
        let Some(config) = config.filter(|path| path.is_absolute() && self.outside(path)) else {
            return Ok(BTreeMap::new());
        };
        let canonical = match config.canonicalize() {
            Ok(path) if self.outside(&path) => path,
            Ok(_) => return Ok(BTreeMap::new()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(error) => return Err(error.into()),
        };
        Ok(rhumbly_workspace::load_semantic_tools(&canonical)?)
    }

    pub fn selected(
        &self,
        plans: &[Plan],
        setup: bool,
        mut overrides: BTreeMap<String, PathBuf>,
    ) -> BTreeMap<String, PathBuf> {
        for (key, name) in candidates(plans, setup) {
            if !overrides.contains_key(key)
                && let Some(path) = self.resolve(name)
            {
                overrides.insert(key.to_owned(), path);
            }
        }
        overrides
    }
}

fn join_search<'a>(entries: impl IntoIterator<Item = &'a Path>) -> OsString {
    // An empty PATH searches the current directory on Unix.
    let joined = env::join_paths(
        entries
            .into_iter()
            .map(rhumbly_core::simplified)
            .filter(|path| env::join_paths([path]).is_ok()),
    );
    joined
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| OsString::from("/dev/null"))
}

fn tool_name(key: &str) -> Option<&'static str> {
    if key == "composer" {
        return Some("composer");
    }
    Language::ALL
        .into_iter()
        .find(|language| language.as_str() == key)
        .map(|language| {
            Plan {
                language,
                detected: true,
                no_config: false,
            }
            .tool()
        })
}

pub(super) fn candidates(
    plans: &[Plan],
    setup: bool,
) -> impl Iterator<Item = (&'static str, &'static str)> {
    let composer = setup
        && plans
            .iter()
            .any(|plan| plan.detected && plan.language == Language::Php);
    plans
        .iter()
        .filter(|plan| plan.detected)
        .map(|plan| (plan.language.as_str(), plan.tool()))
        .chain(composer.then_some(("composer", "composer")))
}

pub(super) fn config_path() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|path| path.join(".config"))
        })
        .map(|path| path.join("rhumbly/config.toml"))
}

pub(super) fn git_common(workspace: &Workspace) -> Option<&Path> {
    let git = workspace.git_dir.as_deref()?;
    if matches!(
        workspace.kind,
        WorkspaceKind::Git {
            is_linked_worktree: true
        }
    ) {
        git.parent()?.parent()
    } else {
        Some(git)
    }
}

fn override_guidance(key: &str, name: &str) -> String {
    format!(
        "install or use a trusted executable named {name:?} and pass --semantic-tool {key}=/absolute/path/{name} or set [semantic.tools].{key} in your user Rhumbly config"
    )
}

fn diagnostic_path(path: &Path) -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .and_then(|home| path.strip_prefix(home).ok())
        .map_or_else(
            || path.to_owned(),
            |relative| {
                if relative.as_os_str().is_empty() {
                    PathBuf::from("~")
                } else {
                    Path::new("~").join(relative)
                }
            },
        )
}

#[cfg(unix)]
fn writable(by: &str, entry: &Path) -> String {
    let entry = diagnostic_path(entry);
    format!(
        "executable or ancestor is {by}-writable: {}",
        entry.display()
    )
}

#[cfg(unix)]
fn check_trusted_chain(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let user = rustix::process::geteuid().as_raw();
    for entry in path.ancestors() {
        let metadata = fs::symlink_metadata(entry)
            .map_err(|error| format!("could not inspect executable or ancestor: {error}"))?;
        if metadata.is_symlink() {
            return Err("executable or ancestor is a symlink".to_owned());
        }
        if metadata.mode() & 0o020 != 0 {
            return Err(writable("group", entry));
        }
        if metadata.mode() & 0o002 != 0 {
            return Err(writable("world", entry));
        }
        if metadata.uid() != user && metadata.uid() != 0 {
            return Err(
                "executable or ancestor is owned by neither the current user nor root".to_owned(),
            );
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_trusted_chain(_: &Path) -> Result<(), String> {
    Err("semantic executable validation requires Unix permissions".to_owned())
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && meta.mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(_: &Path) -> bool {
    false
}
