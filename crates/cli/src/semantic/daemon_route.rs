use crate::{daemon_route::connect_workspace_daemon, mcp::Session};
use rhumbly_daemon::{
    DaemonClient, DaemonError, ErrorCode, LspRequestConfig, ResponseEnvelope, ResponsePayload,
};
use rhumbly_workspace::Workspace;
use std::time::Duration;

pub(super) fn route_lsp(
    workspace: &Workspace,
    timeout: Duration,
    mcp: Option<&Session>,
    send: impl FnOnce(&mut DaemonClient) -> Result<ResponseEnvelope, DaemonError>,
    embedded: impl FnOnce(&Session, &LspRequestConfig<'_>) -> Result<ResponsePayload, DaemonError>,
    extract: impl Fn(ResponsePayload) -> anyhow::Result<serde_json::Value>,
) -> anyhow::Result<Option<serde_json::Value>> {
    let result = send_daemon_lsp(workspace, timeout, send, &extract)?;
    match (result, mcp) {
        (None, Some(session)) => {
            let config = session.lsp_config(&workspace.root, timeout);
            extract(embedded(session, &config)?).map(Some)
        }
        (result, _) => Ok(result),
    }
}

fn send_daemon_lsp(
    workspace: &Workspace,
    timeout: Duration,
    send: impl FnOnce(&mut DaemonClient) -> Result<ResponseEnvelope, DaemonError>,
    extract: impl FnOnce(ResponsePayload) -> anyhow::Result<serde_json::Value>,
) -> anyhow::Result<Option<serde_json::Value>> {
    let Some(mut client) = connect_workspace_daemon(workspace, timeout) else {
        return Ok(None);
    };
    let response = match send(&mut client) {
        Ok(response) => response,
        Err(DaemonError::Ipc(_)) => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    match response.into_result() {
        Ok(payload) => extract(payload).map(Some),
        // A busy daemon did nothing, so the command can run here. Unix keeps reporting it.
        Err(DaemonError::Remote(err)) if cfg!(windows) && err.code == ErrorCode::Busy => Ok(None),
        Err(DaemonError::Remote(err)) if err.code == ErrorCode::Unauthorized => {
            eprintln!(
                "note: running daemon rejected LSP request (missing --trust-lsp or override/external flag); using local LSP fallback"
            );
            Ok(None)
        }
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use rhumbly_daemon::{DaemonConfig, DaemonServer};
    use std::{fs, path::PathBuf};
    use tempfile::tempdir;

    #[cfg(unix)]
    #[test]
    fn refuses_symlinked_index_dir() {
        let outer = tempdir().expect("outer");
        let repo_a = outer.path().join("repo_a");
        let repo_b = outer.path().join("repo_b");
        fs::create_dir_all(&repo_a).expect("mkdir a");
        fs::create_dir_all(&repo_b).expect("mkdir b");

        let ws_a = rhumbly_workspace::discover(&repo_a).expect("ws a");
        let ws_b = rhumbly_workspace::discover(&repo_b).expect("ws b");

        let socket_a = ws_a.index_dir().join("daemon/socket");
        let mut token_os = socket_a.clone().into_os_string();
        token_os.push(".token");
        let token_a = PathBuf::from(token_os);

        let mut cfg = DaemonConfig::new(&repo_a, &socket_a);
        cfg.token_path = Some(token_a.clone());
        let handle = DaemonServer::start(cfg).expect("start daemon a");

        std::os::unix::fs::symlink(ws_a.index_dir(), ws_b.index_dir()).expect("symlink .rhumbly");
        assert!(connect_workspace_daemon(&ws_b, Duration::from_secs(1)).is_none());

        handle.shutdown().expect("shutdown");
        let _ = fs::remove_file(&token_a);
    }

    #[cfg(windows)]
    #[test]
    fn a_busy_daemon_leaves_the_command_to_run_locally() {
        let repo = tempdir().expect("repo");
        let workspace = rhumbly_workspace::discover(repo.path()).expect("workspace");
        let socket = rhumbly_daemon::default_socket_path(&workspace.index_dir()).expect("socket");
        let mut cfg = DaemonConfig::new(repo.path(), &socket);
        cfg.token_path = Some(socket.with_file_name("socket.token"));
        cfg.max_concurrent_requests = 1;
        let handle = DaemonServer::start(cfg).expect("start daemon");
        let silent = DaemonClient::connect(&socket, "x").expect("occupy the only slot");
        std::thread::sleep(Duration::from_millis(100));

        let timeout = Duration::from_secs(5);
        let lsp = send_daemon_lsp(
            &workspace,
            timeout,
            |client| client.ping(),
            |_| Ok(serde_json::Value::Null),
        );
        assert!(lsp.expect("semantic fallback").is_none());
        let graph = crate::daemon_route::read_graph_command(
            repo.path(),
            timeout,
            rhumbly_daemon::DaemonCommand::Status,
        );
        assert!(graph.expect("graph fallback").is_none());

        drop(silent);
        handle.shutdown().expect("shutdown");
        fs::remove_dir_all(socket.parent().expect("parent")).expect("remove test state");
    }

    #[test]
    fn sends_repo_path_and_rejects_cross_workspace_daemon() {
        let outer = tempdir().expect("outer");
        let repo_a = outer.path().join("repo_a");
        let repo_b = outer.path().join("repo_b");
        fs::create_dir_all(&repo_a).expect("mkdir a");
        fs::create_dir_all(&repo_b).expect("mkdir b");

        let ws_b = rhumbly_workspace::discover(&repo_b).expect("ws b");
        let socket_in_b = rhumbly_daemon::default_socket_path(&ws_b.index_dir()).expect("socket");
        let mut token_os = socket_in_b.clone().into_os_string();
        token_os.push(".token");
        let token_in_b = PathBuf::from(token_os);

        let mut cfg = DaemonConfig::new(&repo_a, &socket_in_b);
        cfg.token_path = Some(token_in_b.clone());
        let handle = DaemonServer::start(cfg).expect("start daemon pinned to a");

        let err = send_daemon_lsp(
            &ws_b,
            Duration::from_secs(1),
            |client| client.ping(),
            |_| Ok(serde_json::Value::Null),
        )
        .expect_err("cross-workspace request must be rejected");
        assert!(
            err.to_string().contains("repo_path"),
            "unexpected error: {err}"
        );

        handle.shutdown().expect("shutdown");
        let _ = fs::remove_file(&token_in_b);
        if cfg!(windows) {
            let state = socket_in_b.parent().expect("parent");
            let _ = fs::remove_dir_all(state);
        }
    }
}
