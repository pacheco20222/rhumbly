use crate::output::{Output, escaped, escaped_path};
use anyhow::Context as _;
use rhumbly_daemon::{DaemonClient, DaemonConfig, DaemonServer, ResponsePayload, SessionToken};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

#[derive(clap::Subcommand)]
pub(super) enum DaemonCommand {
    /// Run an authenticated daemon in the foreground until stopped.
    Start(StartArgs),
    /// Ping the daemon and inspect its published index status.
    Status(ConnectionArgs),
    /// Request graceful shutdown of the daemon.
    Stop(ConnectionArgs),
}

#[derive(clap::Args)]
pub(super) struct StartArgs {
    /// IPC socket path. Defaults to daemon/socket under the workspace index directory.
    #[arg(long)]
    socket: Option<PathBuf>,
    /// New owner-only token file. Defaults to the socket path with .token appended.
    #[arg(long)]
    token_file: Option<PathBuf>,
    /// Stop after this many seconds without activity.
    #[arg(long, value_name = "SECS", default_value_t = rhumbly_daemon::DEFAULT_IDLE_TIMEOUT.as_secs(), value_parser = clap::value_parser!(u64).range(1..))]
    idle_timeout: u64,
    /// Maximum number of concurrent requests.
    #[arg(long, default_value_t = rhumbly_daemon::DEFAULT_MAX_CONCURRENT_REQUESTS, value_parser = |text: &str| crate::bounded(text, rhumbly_daemon::HARD_MAX_CONCURRENT_REQUESTS))]
    max_concurrent: usize,
    /// Permit trusted semantic and diagnostics requests to spawn language servers.
    #[arg(long)]
    trust_lsp: bool,
    /// Permit semantic and diagnostics requests to override preset server binaries or args.
    #[arg(long)]
    allow_lsp_server_override: bool,
    /// Permit semantic and diagnostics requests to ground regular files outside the workspace read-only.
    #[arg(long)]
    allow_external_targets: bool,
}

#[derive(clap::Args)]
pub(super) struct ConnectionArgs {
    /// Path to the daemon IPC socket.
    #[arg(long)]
    socket: PathBuf,
    /// Owner-only token file created by daemon start.
    #[arg(long)]
    token_file: PathBuf,
}

impl DaemonCommand {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        match self {
            Self::Start(args) => args.run(repo),
            Self::Status(args) => args.status(output),
            Self::Stop(args) => {
                args.connect()?.shutdown()?.into_result()?;
                eprintln!("daemon: shutdown requested");
                Ok(())
            }
        }
    }
}

impl StartArgs {
    fn run(self, repo: &Path) -> anyhow::Result<()> {
        let workspace = rhumbly_workspace::discover(repo)?;
        let socket = match self.socket {
            Some(socket) => socket,
            None => default_socket(&workspace.index_dir())?,
        };
        let default_token = self.token_file.is_none();
        let token_file = self.token_file.unwrap_or_else(|| {
            let mut path = socket.clone().into_os_string();
            path.push(".token");
            path.into()
        });
        let mut config = DaemonConfig::new(workspace.root, std::path::absolute(socket)?);
        config.idle_timeout = Duration::from_secs(self.idle_timeout);
        config.max_concurrent_requests = self.max_concurrent;
        config.trust_lsp = self.trust_lsp;
        config.allow_lsp_server_override = self.allow_lsp_server_override;
        config.allow_external_targets = self.allow_external_targets;
        let mut handle = DaemonServer::start(config)?;
        let flag = Arc::clone(handle.shutdown_flag());
        ctrlc::set_handler(move || flag.store(true, Ordering::Release))?;
        if default_token {
            remove_previous_token(&token_file)?;
        }
        write_new_token(&token_file, handle.token().as_str())?;
        eprintln!(
            "daemon: started  socket {}  token file {}",
            escaped_path(handle.socket_path()),
            escaped_path(&token_file)
        );
        handle.wait()?;
        Ok(())
    }
}

/// Deletes the previous daemon's token at the default name on Windows, where it is out of sight in
/// the user profile. This daemon holds the endpoint lock, so no other one is using it. A file that
/// is not a token Rhumbly wrote stays, and the daemon then refuses to overwrite it.
#[cfg(windows)]
fn remove_previous_token(path: &Path) -> anyhow::Result<()> {
    use std::io::Read;
    let inspect = || format!("inspect previous token file {path:?}");
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(inspect),
    }
    let mut raw = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(TOKEN_LEN + 1).read_to_end(&mut raw))
        .with_context(inspect)?;
    // Empty when a daemon died between creating and writing it.
    let ours =
        raw.is_empty() || (raw.len() as u64 == TOKEN_LEN && raw.iter().all(u8::is_ascii_hexdigit));
    if ours {
        std::fs::remove_file(path)
            .with_context(|| format!("remove previous token file {path:?}"))?;
    }
    Ok(())
}

/// Characters in a generated session token.
#[cfg(windows)]
const TOKEN_LEN: u64 = 64;

#[cfg(unix)]
fn remove_previous_token(_path: &Path) -> anyhow::Result<()> {
    Ok(())
}

fn default_socket(index_dir: &Path) -> anyhow::Result<PathBuf> {
    match std::fs::symlink_metadata(index_dir) {
        Ok(metadata) => anyhow::ensure!(
            metadata.is_dir(),
            "invalid workspace index directory {:?}",
            rhumbly_core::simplified(index_dir)
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "inspect index directory {:?}",
                    rhumbly_core::simplified(index_dir)
                )
            });
        }
    }
    Ok(rhumbly_daemon::default_socket_path(index_dir)?)
}

impl ConnectionArgs {
    fn connect(&self) -> anyhow::Result<DaemonClient> {
        let token = SessionToken::read_from_file(&self.token_file)?;
        DaemonClient::connect(&self.socket, token.as_str()).with_context(|| {
            format!(
                "could not connect to daemon socket {:?}",
                rhumbly_core::simplified(&self.socket)
            )
        })
    }

    fn status(&self, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let mut client = self.connect()?;
        let ping = client.ping()?;
        let status = client.status()?;
        let ResponsePayload::Pong {
            pid,
            uptime_ms,
            repo_root,
        } = ping.clone().into_result()?
        else {
            anyhow::bail!("unexpected daemon ping response");
        };
        status.clone().into_result()?;
        let freshness = status
            .snapshot
            .as_ref()
            .map_or("unavailable", |snapshot| snapshot.freshness.as_str());
        output.emit(
            "rhumbly.daemon.status.v1",
            serde_json::json!({"ping": ping, "status": status}),
            format_args!(
                "daemon: running  pid {pid}  uptime {uptime_ms} ms  index {}  repo {}",
                escaped(freshness),
                escaped(&repo_root)
            ),
        )
    }
}

pub(super) fn write_new_token(path: &Path, token: &str) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::{
            fs::{self, OpenOptions, Permissions},
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
        };
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let parent_meta = fs::symlink_metadata(parent).with_context(|| {
            format!(
                "inspect token parent directory {:?}",
                rhumbly_core::simplified(parent)
            )
        })?;
        if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
            anyhow::bail!(
                "token parent directory {:?} must be a real directory",
                rhumbly_core::simplified(parent)
            );
        }
        if parent_meta.permissions().mode() & 0o077 != 0 {
            anyhow::bail!(
                "token parent directory {:?} must be owner-only (0700)",
                rhumbly_core::simplified(parent)
            );
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("create token file {:?}", rhumbly_core::simplified(path)))?;
        if let Err(err) = file
            .set_permissions(Permissions::from_mode(0o600))
            .and_then(|()| file.write_all(token.as_bytes()))
        {
            let _ = fs::remove_file(path);
            return Err(err)
                .with_context(|| format!("write token file {:?}", rhumbly_core::simplified(path)));
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        Ok(rhumbly_daemon::write_new_token_file(path, token)?)
    }
}
