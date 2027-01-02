use super::Stream;
use crate::{DaemonError, auth::ensure_secure_parent};
use std::{
    fs, io,
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
};

pub(super) struct UnixEndpoint {
    listener: UnixListener,
    socket_path: PathBuf,
}

impl UnixEndpoint {
    pub(super) fn path(&self) -> &Path {
        &self.socket_path
    }

    pub(super) fn try_accept(&self) -> io::Result<Option<Stream>> {
        match self.listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                Ok(Some(Stream::Unix(stream)))
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub(super) fn cleanup(&self) {
        if let Ok(meta) = fs::symlink_metadata(&self.socket_path)
            && !meta.file_type().is_symlink()
            && meta.file_type().is_socket()
        {
            let _ = fs::remove_file(&self.socket_path);
        }
    }
}

pub(super) fn bind(socket_path: &Path) -> Result<UnixEndpoint, DaemonError> {
    let canonical_socket = prepare_socket_path(socket_path)?;
    clean_stale_socket(&canonical_socket)?;
    let listener = UnixListener::bind(&canonical_socket)
        .map_err(|source| DaemonError::io(&canonical_socket, source))?;
    fs::set_permissions(&canonical_socket, fs::Permissions::from_mode(0o600))
        .map_err(|source| DaemonError::io(&canonical_socket, source))?;
    verify_socket_permissions(&canonical_socket)?;
    listener.set_nonblocking(true).map_err(DaemonError::Ipc)?;
    Ok(UnixEndpoint {
        listener,
        socket_path: canonical_socket,
    })
}

/// Accepts the refusal of a timeout by a socket that the peer has closed: macOS reports it as
/// EINVAL. Such a socket never blocks, and what the peer wrote before closing stays readable.
/// A timeout that is invalid in itself has no system error code and stays an error.
pub(super) fn unless_closed(result: io::Result<()>) -> Result<(), DaemonError> {
    match result {
        Err(error)
            if error.kind() == io::ErrorKind::InvalidInput && error.raw_os_error().is_some() =>
        {
            Ok(())
        }
        other => other.map_err(DaemonError::Ipc),
    }
}

pub(super) fn connect(socket_path: &Path) -> Result<Stream, DaemonError> {
    if let Some(parent) = socket_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let parent_meta =
            fs::symlink_metadata(parent).map_err(|source| DaemonError::io(parent, source))?;
        if parent_meta.file_type().is_symlink() {
            return Err(DaemonError::unsafe_path(
                parent,
                "socket parent directory must not be a symlink",
            ));
        }
    }
    let meta =
        fs::symlink_metadata(socket_path).map_err(|source| DaemonError::io(socket_path, source))?;
    if meta.file_type().is_symlink() {
        return Err(DaemonError::unsafe_path(
            socket_path,
            "socket path must not be a symlink",
        ));
    }
    if !meta.file_type().is_socket() {
        return Err(DaemonError::unsafe_path(
            socket_path,
            "target path is not a socket",
        ));
    }
    let stream = UnixStream::connect(socket_path).map_err(DaemonError::Ipc)?;
    Ok(Stream::Unix(stream))
}

fn prepare_socket_path(socket_path: &Path) -> Result<PathBuf, DaemonError> {
    let file_name = socket_path
        .file_name()
        .ok_or_else(|| DaemonError::Config(format!("invalid socket path {socket_path:?}")))?;
    let parent = socket_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| DaemonError::Config(format!("socket path {socket_path:?} has no parent")))?;
    if let Ok(meta) = fs::symlink_metadata(socket_path)
        && meta.file_type().is_symlink()
    {
        return Err(DaemonError::unsafe_path(
            socket_path,
            "socket path must not be a symlink",
        ));
    }
    ensure_secure_parent(parent)?;
    let canonical_parent =
        fs::canonicalize(parent).map_err(|source| DaemonError::io(parent, source))?;
    Ok(canonical_parent.join(file_name))
}

fn clean_stale_socket(socket_path: &Path) -> Result<(), DaemonError> {
    let meta = match fs::symlink_metadata(socket_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(DaemonError::io(socket_path, err)),
    };
    if meta.file_type().is_symlink() {
        return Err(DaemonError::unsafe_path(
            socket_path,
            "socket path must not be a symlink",
        ));
    }
    if !meta.file_type().is_socket() {
        return Err(DaemonError::unsafe_path(
            socket_path,
            "existing path at socket location is not a socket",
        ));
    }
    match UnixStream::connect(socket_path) {
        Ok(_) => Err(DaemonError::unsafe_path(
            socket_path,
            "socket is already in use by an active daemon",
        )),
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            fs::remove_file(socket_path).map_err(|rm_err| DaemonError::io(socket_path, rm_err))
        }
        Err(err) => Err(DaemonError::io(socket_path, err)),
    }
}

fn verify_socket_permissions(socket_path: &Path) -> Result<(), DaemonError> {
    let meta =
        fs::symlink_metadata(socket_path).map_err(|source| DaemonError::io(socket_path, source))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
        return Err(DaemonError::unsafe_path(
            socket_path,
            "bound path is not a real socket",
        ));
    }
    if (meta.permissions().mode() & 0o777) != 0o600 {
        return Err(DaemonError::unsafe_path(
            socket_path,
            "socket file permissions must be 0600",
        ));
    }
    Ok(())
}
