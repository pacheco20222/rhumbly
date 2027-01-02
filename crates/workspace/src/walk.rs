use crate::{Workspace, WorkspaceError, stamps};
use ignore::{DirEntry, WalkBuilder, gitignore::GitignoreBuilder};
use rhumbly_core::RelativePath;
use std::{
    collections::BTreeSet,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

/// A denylist of common secret filenames. Other paths can still contain secrets.
const SECRET_PATTERNS: &[&str] = &[
    ".env",
    ".env.*",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "id_rsa*",
    "id_ed25519*",
    "id_ecdsa*",
    ".npmrc",
    ".pypirc",
    ".netrc",
    "credentials.json",
    "*.keystore",
    "*.jks",
    ".envrc",
    ".git-credentials",
    "*.p8",
    "*.ppk",
    "*.kdbx",
    "*.gpg",
    ".htpasswd",
    "*.tfvars",
    "terraform.tfstate*",
    ".dockercfg",
    "**/.docker/config.json",
    "**/.aws/credentials",
    "service-account*.json",
    "secrets.*",
    "*.keystore.*",
];

/// Resource bounds for a workspace walk.
#[derive(Clone, Copy, Debug)]
pub struct WalkLimits {
    /// Files above this size are listed without being hashed.
    pub max_file_bytes: u64,
    /// Maximum eligible files, including oversized files.
    pub max_files: usize,
    /// Maximum directory depth walked below the root. Deeper entries are not visited.
    pub max_depth: usize,
    /// Maximum cumulative bytes an indexing or status run may read for hashing.
    /// Checked after each file, so it may be overshot by at most one file.
    pub max_total_bytes: u64,
}

impl Default for WalkLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: 8 * 1024 * 1024,
            max_files: 2_000_000,
            max_depth: 64,
            max_total_bytes: 16 * 1024 * 1024 * 1024,
        }
    }
}

/// Metadata for one eligible regular file.
#[derive(Debug)]
pub struct WalkedFile {
    /// Canonical workspace-relative path.
    pub path: RelativePath,
    /// File size in bytes.
    pub size: u64,
    /// Modification time in Unix nanoseconds.
    pub mtime_ns: i64,
    /// Whether the file exceeds the hashing limit.
    pub oversized: bool,
}

/// Entries skipped during enumeration.
#[derive(Clone, Copy, Debug, Default)]
pub struct SkipCounts {
    /// Symlinks encountered without following them.
    pub symlinks: usize,
    /// Paths whose names cannot be represented by Rhumbly.
    pub invalid_paths: usize,
    /// Secret entries encountered after applying workspace ignore rules.
    pub secrets: usize,
    /// Ignore-file diagnostics counted without exposing rule contents.
    pub ignore_errors: usize,
    /// Entries whose directory or metadata could not be read.
    pub unreadable: usize,
    /// Directories at the depth limit whose contents were not walked.
    /// Files below them are neither indexed nor counted.
    pub too_deep: usize,
}

impl SkipCounts {
    fn count_error(&mut self, error: &ignore::Error, in_ignore_file: bool) {
        use ignore::Error;
        match error {
            Error::Partial(errors) => {
                for error in errors {
                    self.count_error(error, true);
                }
            }
            Error::WithPath { err, .. } | Error::WithDepth { err, .. } => {
                self.count_error(err, in_ignore_file);
            }
            Error::Io(_) if !in_ignore_file => self.unreadable += 1,
            _ => self.ignore_errors += 1,
        }
    }
}

/// Eligible files in canonical path order and skip counts.
#[derive(Debug, Default)]
pub struct WalkOutcome {
    /// Regular files, including oversized files.
    pub files: Vec<WalkedFile>,
    /// Entries skipped by Rhumbly.
    pub skipped: SkipCounts,
    /// The symlinks counted in `skipped` whose paths Rhumbly can represent.
    pub links: Vec<RelativePath>,
}

/// Walks the workspace sequentially using Git and Rhumbly ignore rules.
pub fn walk(workspace: &Workspace, limits: &WalkLimits) -> Result<WalkOutcome, WorkspaceError> {
    Ok(walk_until(workspace, limits, || false)?.unwrap_or_default())
}

/// Like [walk], returning no partial listing if cancelled during enumeration.
pub fn walk_until(
    workspace: &Workspace,
    limits: &WalkLimits,
    cancelled: impl Fn() -> bool,
) -> Result<Option<WalkOutcome>, WorkspaceError> {
    walk_scoped(workspace, limits, cancelled, None)
}

/// Walks the workspace, pruning directories rejected by the caller.
pub fn walk_pruned(
    workspace: &Workspace,
    limits: &WalkLimits,
    prune: impl Fn(&RelativePath) -> bool + Send + Sync + 'static,
) -> Result<WalkOutcome, WorkspaceError> {
    Ok(
        walk_with_filter(workspace, limits, || false, None, Some(Box::new(prune)))?
            .unwrap_or_default(),
    )
}

pub(crate) fn walk_scoped(
    workspace: &Workspace,
    limits: &WalkLimits,
    cancelled: impl Fn() -> bool,
    submodules: Option<Arc<Mutex<BTreeSet<RelativePath>>>>,
) -> Result<Option<WalkOutcome>, WorkspaceError> {
    walk_with_filter(workspace, limits, cancelled, submodules, None)
}

type PruneDirectory = Box<dyn Fn(&RelativePath) -> bool + Send + Sync>;

fn walk_with_filter(
    workspace: &Workspace,
    limits: &WalkLimits,
    cancelled: impl Fn() -> bool,
    submodules: Option<Arc<Mutex<BTreeSet<RelativePath>>>>,
    prune: Option<PruneDirectory>,
) -> Result<Option<WalkOutcome>, WorkspaceError> {
    let mut builder = WalkBuilder::new(&workspace.root);
    let secrets = configure(&mut builder, &workspace.root, submodules, prune)?;
    builder.max_depth(Some(limits.max_depth));
    let mut outcome = WalkOutcome::default();
    for entry in builder.build() {
        if cancelled() {
            return Ok(None);
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                outcome.skipped.count_error(&error, false);
                continue;
            }
        };
        if let Some(error) = entry.error() {
            outcome.skipped.count_error(error, true);
        }
        if entry.depth() == limits.max_depth && entry.file_type().is_some_and(|kind| kind.is_dir())
        {
            outcome.skipped.too_deep += 1;
        }
        if entry.file_type().is_some_and(|kind| kind.is_symlink())
            && let Some(path) = relative_path(entry.path(), &workspace.root)
        {
            outcome.links.push(path);
        }
        let Some(file) = walked_file(&entry, &workspace.root, &mut outcome.skipped, limits) else {
            continue;
        };
        if outcome.files.len() == limits.max_files {
            return Err(WorkspaceError::TooManyFiles(limits.max_files));
        }
        outcome.files.push(file);
    }
    outcome.skipped.secrets = secrets.load(Ordering::Relaxed);
    outcome
        .files
        .sort_unstable_by(|left, right| left.path.cmp(&right.path));
    Ok(Some(outcome))
}

fn configure(
    builder: &mut WalkBuilder,
    root: &Path,
    submodules: Option<Arc<Mutex<BTreeSet<RelativePath>>>>,
    prune: Option<PruneDirectory>,
) -> Result<Arc<AtomicUsize>, WorkspaceError> {
    let count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&count);
    let secrets = secret_rules(root)?;
    let root_path = root.to_owned();
    builder
        .current_dir(root)
        .hidden(false)
        .ignore(false)
        .parents(false)
        .require_git(false)
        .follow_links(false)
        .add_custom_ignore_filename(".rhumblyignore")
        .filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            if matches!(entry.file_name().to_str(), Some(".git" | ".rhumbly")) {
                return false;
            }
            let is_dir = entry.file_type().is_some_and(|kind| kind.is_dir());
            if secrets.matched(entry.path(), is_dir).is_ignore() {
                counter.fetch_add(1, Ordering::Relaxed);
                return false;
            }
            if is_dir
                && let Some(prune) = &prune
                && relative_path(entry.path(), &root_path).is_some_and(|path| prune(&path))
            {
                return false;
            }
            if let Some(submodules) = &submodules
                && let Some(path) = relative_path(entry.path(), &root_path)
            {
                let mut paths = submodules.lock().unwrap_or_else(|error| error.into_inner());
                if is_dir && entry.path().join(".git").symlink_metadata().is_ok() {
                    paths.insert(path.clone());
                }
                return !paths.contains(&path);
            }
            true
        });
    Ok(count)
}

fn walked_file(
    entry: &DirEntry,
    root: &Path,
    skipped: &mut SkipCounts,
    limits: &WalkLimits,
) -> Option<WalkedFile> {
    let kind = entry.file_type()?;
    if kind.is_symlink() {
        skipped.symlinks += 1;
    }
    if !kind.is_file() {
        return None;
    }
    let Some(path) = relative_path(entry.path(), root) else {
        skipped.invalid_paths += 1;
        return None;
    };
    let Ok((size, mtime_ns)) = entry
        .metadata()
        .and_then(|metadata| stamps(&metadata).map_err(ignore::Error::Io))
    else {
        skipped.unreadable += 1;
        return None;
    };
    Some(WalkedFile {
        path,
        size,
        mtime_ns,
        oversized: size > limits.max_file_bytes,
    })
}

fn relative_path(path: &Path, root: &Path) -> Option<RelativePath> {
    let relative = path.strip_prefix(root).ok()?.to_str()?;
    #[cfg(windows)]
    let relative = relative.replace('\\', "/");
    RelativePath::new(relative).ok()
}

pub(crate) fn secret_rules(root: &Path) -> Result<ignore::gitignore::Gitignore, ignore::Error> {
    let mut secrets = GitignoreBuilder::new(root);
    secrets.case_insensitive(true)?;
    for pattern in SECRET_PATTERNS {
        secrets.add_line(None, pattern)?;
    }
    secrets.build()
}
