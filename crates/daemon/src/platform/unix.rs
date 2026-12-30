//! Owner-only permission bits and `/dev/urandom`.

use crate::DaemonError;
use std::{
    fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub(crate) fn fill_random(bytes: &mut [u8]) -> Result<(), DaemonError> {
    let path = Path::new("/dev/urandom");
    let mut file = fs::File::open(path).map_err(|source| DaemonError::io(path, source))?;
    file.read_exact(bytes)
        .map_err(|source| DaemonError::io(path, source))
}

/// Unix protects state with mode bits, so any location will do.
pub(crate) fn check_state_location(_path: &Path) -> Result<(), DaemonError> {
    Ok(())
}

pub(crate) fn verify_private_dir(path: &Path, meta: &fs::Metadata) -> Result<(), DaemonError> {
    verify_owner_only_mode(
        path,
        meta,
        "runtime directory must not allow group or other access (expected 0700)",
    )
}

pub(crate) fn verify_private_file(path: &Path, meta: &fs::Metadata) -> Result<(), DaemonError> {
    verify_owner_only_mode(
        path,
        meta,
        "token file must not allow group or other access (expected 0600)",
    )
}

fn verify_owner_only_mode(
    path: &Path,
    meta: &fs::Metadata,
    reason: &'static str,
) -> Result<(), DaemonError> {
    if (meta.permissions().mode() & 0o077) != 0 {
        return Err(DaemonError::unsafe_path(path, reason));
    }
    Ok(())
}

pub(crate) fn default_socket_path(index_dir: &Path) -> Result<PathBuf, DaemonError> {
    Ok(index_dir.join("daemon/socket"))
}

/// Only the owner can open the socket, so a connection may stay after a frame without the token.
pub(crate) const CLOSE_UNAUTHENTICATED: bool = false;
