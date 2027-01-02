//! Trust-gated, deadline-bounded live LSP client over stdio JSON-RPC.

mod capabilities;
mod diagnostic_requests;
mod documents;
mod edit_ops;
mod file_listing;
mod ide_ops;
mod initialize;
mod intelephense;
mod msbuild;
mod phpactor;
mod project_evidence;
mod project_loads;
mod readiness;
mod rpc;
mod stderr;
mod tsserver;

pub use crate::lsp_live::resolve::{
    LIVE_LSP_EXTRACTOR, LspClientConfig, LspLocation, LspNavigationResult,
};
use crate::lsp_live::{
    LspLiveError, ServerTrust,
    encoding::byte_offset_to_utf16_position,
    external::TargetScope,
    resolve::ground_locations,
    transport::{LspWriter, remaining_until, spawn_reader, spawn_writer},
    trust::build_command,
    uri::{canonicalize_workspace_root, path_to_file_uri, read_workspace_file},
};
pub use edit_ops::{
    LspCodeActionPreview, LspCodeActionsPreview, LspFormatPreview, LspRenamePreview,
    validate_new_name,
};
use rhumbly_core::{Certainty, RelativePath};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::mpsc::Receiver,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const SHUTDOWN_EXIT_POLL_INTERVAL: Duration = Duration::from_millis(10);
const MAX_SHUTDOWN_EXIT_WAIT: Duration = Duration::from_millis(500);

pub(super) struct OpenedDoc {
    pub(super) version: i64,
    pub(super) hash: blake3::Hash,
    pub(super) last_used: u64,
}

pub(super) struct PublishedDiagnostics {
    pub(super) items: Vec<Value>,
}

/// Bounded live LSP client owning a single isolated language server child process.
pub struct LiveLspClient {
    config: LspClientConfig,
    workspace_settings: Option<Value>,
    workspace_settings_hash: blake3::Hash,
    canonical_root: PathBuf,
    child: Option<Child>,
    writer: Option<LspWriter>,
    rx: Receiver<Result<Value, LspLiveError>>,
    stderr_events: Receiver<stderr::StderrEvent>,
    readiness: readiness::Readiness,
    capabilities: Value,
    next_id: i64,
    opened_docs: BTreeMap<RelativePath, OpenedDoc>,
    doc_use_seq: u64,
    published: BTreeMap<RelativePath, PublishedDiagnostics>,
    /// `Some(false)` when the server advertised capabilities without `diagnosticProvider.workspaceDiagnostics`.
    supports_workspace_diagnostics: Option<bool>,
    edit_capabilities: edit_ops::EditCapabilities,
    /// The server is csharp-ls, whose load state needs a check.
    probes_project_load: bool,
    /// Private cache folder of the server, removed after the server has stopped.
    _server_cache: Option<TempDir>,
}

/// Whether the resolved or the approved executable has a matching lowercase file stem.
fn launches(cmd: &Command, trust: &ServerTrust, matches: impl Fn(&str) -> bool) -> bool {
    let named = |path: &Path| {
        path.file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| matches(&stem.to_ascii_lowercase()))
    };
    named(Path::new(cmd.get_program()))
        || matches!(trust, ServerTrust::ExplicitlyApproved { command, .. } if named(Path::new(command)))
}

impl LiveLspClient {
    /// Validates `trust`, spawns the language server directly without a shell, and completes
    /// the `initialize` + `initialized` LSP handshake within `config.limits.request_timeout`.
    pub fn spawn(
        mut config: LspClientConfig,
        trust: &ServerTrust,
        workspace_root: &Path,
    ) -> Result<Self, LspLiveError> {
        let canonical_root = canonicalize_workspace_root(workspace_root)?;
        let mut cmd = build_command(trust, &canonical_root)?;
        let mut workspace_config =
            rhumbly_workspace::load_lsp_config(&canonical_root, &config.language_id)?;
        let intelephense = launches(&cmd, trust, |name| name == "intelephense");
        // Phpactor can hide behind any launcher name, so only the known safe server is exempt
        // for PHP and for unknown extensions, which include PHP files such as `.inc`.
        // It can also be selected by name for a file in another language.
        if (matches!(config.language_id.as_str(), "php" | "plaintext") && !intelephense)
            || launches(&cmd, trust, |name| name.starts_with("php"))
        {
            workspace_config.init_options = Some(phpactor::startup_options());
        }
        if let Some(options) = &mut workspace_config.init_options {
            tsserver::validate_workspace_options(options, &canonical_root)?;
        }
        config.initialization_options = config
            .initialization_options
            .or(workspace_config.init_options);
        tsserver::apply_fallback(&mut config, &canonical_root, Path::new(cmd.get_program()));
        let msbuild = !intelephense
            && (config.language_id == "csharp" || launches(&cmd, trust, msbuild::is_server));
        let server_cache = if intelephense {
            Some(intelephense::use_private_cache(
                &mut config.initialization_options,
            )?)
        } else if msbuild {
            Some(msbuild::use_private_obj(&mut cmd)?)
        } else {
            None
        };
        let workspace_settings_hash = initialize::settings_hash(&workspace_config.settings)?;
        let rust_analyzer = launches(&cmd, trust, |name| name == "rust-analyzer");
        let typescript = launches(&cmd, trust, |name| name == "typescript-language-server");
        let mut child = cmd.spawn()?;
        let stderr_events = match child.stderr.take().map(stderr::watch).transpose() {
            Ok(Some(events)) => events,
            Ok(None) => {
                kill_and_reap(&mut child);
                return Err(LspLiveError::Protocol("missing child stderr pipe".into()));
            }
            Err(error) => {
                kill_and_reap(&mut child);
                return Err(error.into());
            }
        };
        let Some(stdin) = child.stdin.take() else {
            kill_and_reap(&mut child);
            return Err(LspLiveError::Protocol(
                "missing child stdin pipe".to_owned(),
            ));
        };
        let Some(stdout) = child.stdout.take() else {
            kill_and_reap(&mut child);
            return Err(LspLiveError::Protocol(
                "missing child stdout pipe".to_owned(),
            ));
        };
        let writer = match spawn_writer(stdin) {
            Ok(writer) => writer,
            Err(err) => {
                kill_and_reap(&mut child);
                return Err(err);
            }
        };
        let rx = spawn_reader(stdout, config.limits);

        let mut client = Self {
            config,
            workspace_settings: workspace_config.settings,
            workspace_settings_hash,
            canonical_root,
            child: Some(child),
            writer: Some(writer),
            rx,
            stderr_events,
            readiness: readiness::Readiness::default(),
            capabilities: Value::Null,
            next_id: 1,
            opened_docs: BTreeMap::new(),
            doc_use_seq: 0,
            probes_project_load: false,
            published: BTreeMap::new(),
            supports_workspace_diagnostics: None,
            edit_capabilities: edit_ops::EditCapabilities::default(),
            _server_cache: server_cache,
        };
        client.readiness.indexes_workspace = intelephense;
        client.readiness.rust_analyzer = rust_analyzer;
        client.readiness.projects = typescript.then(Default::default);
        client.initialize()?;
        Ok(client)
    }

    /// Returns the OS process ID of the active language server child, if still owned.
    pub fn child_id(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// Returns `true` when the writer pipe is open and the child process has not exited.
    pub fn is_alive(&mut self) -> bool {
        self.writer.is_some()
            && self
                .child
                .as_mut()
                .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }

    /// Updates the per-request wall-clock timeout for subsequent exchanges.
    pub fn set_request_timeout(&mut self, timeout: Duration) {
        self.config.limits.request_timeout = timeout;
    }

    /// Updates opt-in read-only external-target grounding for subsequent requests.
    pub fn set_allow_external_targets(&mut self, allow: bool) {
        self.config.allow_external_targets = allow;
    }

    /// Returns the canonical workspace root directory associated with this session.
    pub fn workspace_root(&self) -> &Path {
        &self.canonical_root
    }

    /// Notifies the language server of an opened document's full text (`textDocument/didOpen`).
    pub fn did_open(&mut self, path: &RelativePath, text: &str) -> Result<(), LspLiveError> {
        self.sync_document(path, text)
    }

    /// Queries `textDocument/definition` at canonical UTF-8 `byte_offset` inside `path`.
    pub fn definition(
        &mut self,
        path: &RelativePath,
        byte_offset: usize,
    ) -> Result<LspNavigationResult, LspLiveError> {
        self.navigate(
            "textDocument/definition",
            path,
            byte_offset,
            None,
            Certainty::Inferred,
        )
    }

    /// Queries `textDocument/references` at canonical UTF-8 `byte_offset` inside `path`.
    pub fn references(
        &mut self,
        path: &RelativePath,
        byte_offset: usize,
        include_declaration: bool,
    ) -> Result<LspNavigationResult, LspLiveError> {
        self.navigate(
            "textDocument/references",
            path,
            byte_offset,
            Some(include_declaration),
            Certainty::Inferred,
        )
    }

    /// Queries `textDocument/implementation` at canonical UTF-8 `byte_offset` inside `path`.
    ///
    /// Always classifies resolved targets as [`Certainty::Candidate`] because static
    /// implementation candidates do not prove runtime dispatch.
    pub fn implementation(
        &mut self,
        path: &RelativePath,
        byte_offset: usize,
    ) -> Result<LspNavigationResult, LspLiveError> {
        self.navigate(
            "textDocument/implementation",
            path,
            byte_offset,
            None,
            Certainty::Candidate,
        )
    }

    /// Queries the static type definition for a UTF-8 byte offset.
    pub fn type_definition(
        &mut self,
        path: &RelativePath,
        byte_offset: usize,
    ) -> Result<LspNavigationResult, LspLiveError> {
        self.navigate(
            "textDocument/typeDefinition",
            path,
            byte_offset,
            None,
            Certainty::VerifiedStatic,
        )
    }

    /// Gracefully sends `shutdown` + `exit` and reaps the child process within timeout bounds.
    pub fn shutdown(mut self) -> Result<(), LspLiveError> {
        let shutdown_result = self.send_request("shutdown", Value::Null);
        let exit_result = self.send_notification("exit", Value::Null);
        drop(self.writer.take());

        let wait_limit = self
            .config
            .limits
            .request_timeout
            .min(MAX_SHUTDOWN_EXIT_WAIT);
        // A server that is still running after the grace period is killed and reaped. That
        // is a clean teardown when it acknowledged `shutdown` (rust-analyzer can linger on a
        // cargo check); without the acknowledgement the request error is reported instead.
        let exited = self.wait_child_bounded(wait_limit)?;
        shutdown_result?;
        if exited {
            exit_result?;
        }
        Ok(())
    }

    pub(super) fn workspace_folder(&self) -> Result<(String, Value), LspLiveError> {
        let root_uri = path_to_file_uri(&self.canonical_root, None)?;
        let folder_name = self
            .canonical_root
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("workspace");
        let folder = json!({ "uri": root_uri, "name": folder_name });
        Ok((root_uri, folder))
    }

    fn navigate(
        &mut self,
        method: &str,
        path: &RelativePath,
        byte_offset: usize,
        include_declaration: Option<bool>,
        target_certainty: Certainty,
    ) -> Result<LspNavigationResult, LspLiveError> {
        let max_bytes = self.config.limits.max_message_bytes;
        let source = read_workspace_file(&self.canonical_root, path, max_bytes)?;
        self.check_opened_source(path, &source)?;
        let position = byte_offset_to_utf16_position(&source, byte_offset)
            .ok_or(LspLiveError::InvalidPosition)?;
        let uri = path_to_file_uri(&self.canonical_root, Some(path))?;

        let mut params = json!({
            "textDocument": { "uri": uri },
            "position": position,
        });
        if let Some(include_decl) = include_declaration
            && let Some(obj) = params.as_object_mut()
        {
            obj.insert(
                "context".to_owned(),
                json!({ "includeDeclaration": include_decl }),
            );
        }

        let response = self.send_request(method, params)?;
        let result = ground_locations(
            &self.canonical_root,
            &self.config.limits,
            response,
            target_certainty,
            TargetScope::new(
                &self.canonical_root,
                path,
                self.config.allow_external_targets,
            ),
        )?;
        let input_hash = blake3::hash(source.as_bytes()).to_hex();
        self.verify_locations_fresh(result.locations.iter(), Some((path, input_hash.as_str())))?;
        Ok(result)
    }

    fn wait_child_bounded(&mut self, limit: Duration) -> Result<bool, LspLiveError> {
        let Some(mut child) = self.child.take() else {
            return Ok(true);
        };
        let Some(deadline) = Instant::now().checked_add(limit) else {
            kill_and_reap(&mut child);
            return Err(LspLiveError::Protocol(
                "shutdown timeout overflows monotonic clock".to_owned(),
            ));
        };
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return Ok(true),
                Ok(None) => {}
                Err(err) => {
                    kill_and_reap(&mut child);
                    return Err(LspLiveError::Io(err));
                }
            }
            let Some(remaining) = remaining_until(deadline) else {
                kill_and_reap(&mut child);
                return Ok(false);
            };
            thread::sleep(remaining.min(SHUTDOWN_EXIT_POLL_INTERVAL));
        }
    }

    fn terminate_child(&mut self) {
        drop(self.writer.take());
        if let Some(mut child) = self.child.take() {
            kill_and_reap(&mut child);
        }
    }
}

fn kill_and_reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

impl Drop for LiveLspClient {
    fn drop(&mut self) {
        self.terminate_child();
    }
}
