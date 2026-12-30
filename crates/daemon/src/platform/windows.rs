//! Windows has no mode bits, and reading ACLs needs `unsafe` code. Daemon state is therefore
//! accepted only inside the user profile, whose inherited ACL admits the user, `SYSTEM` and
//! administrators.

use crate::DaemonError;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

const OUTSIDE_PROFILE: &str = "daemon sockets and token files must be inside the user profile";

pub(crate) fn fill_random(bytes: &mut [u8]) -> Result<(), DaemonError> {
    getrandom::fill(bytes).map_err(|error| {
        DaemonError::Config(format!("operating system random source failed: {error}"))
    })
}

/// Refuses `path` unless its nearest existing ancestor resolves into the user profile.
pub(crate) fn check_state_location(path: &Path) -> Result<(), DaemonError> {
    let profile = environment_dir("USERPROFILE")?;
    let profile = fs::canonicalize(&profile).map_err(|source| DaemonError::io(&profile, source))?;
    let absolute = std::path::absolute(path).map_err(|source| DaemonError::io(path, source))?;
    let existing = absolute
        .ancestors()
        .find(|ancestor| ancestor.symlink_metadata().is_ok())
        .ok_or_else(|| DaemonError::unsafe_path(path, OUTSIDE_PROFILE))?;
    let resolved = fs::canonicalize(existing).map_err(|source| DaemonError::io(path, source))?;
    if !resolved.starts_with(&profile) {
        return Err(DaemonError::unsafe_path(path, OUTSIDE_PROFILE));
    }
    Ok(())
}

pub(crate) fn verify_private_dir(path: &Path, _meta: &fs::Metadata) -> Result<(), DaemonError> {
    check_state_location(path)
}

pub(crate) fn verify_private_file(path: &Path, _meta: &fs::Metadata) -> Result<(), DaemonError> {
    check_state_location(path)
}

/// One runtime directory per workspace index under `%LOCALAPPDATA%`, because the index itself
/// may be on a drive that other users can write.
pub(crate) fn default_socket_path(index_dir: &Path) -> Result<PathBuf, DaemonError> {
    let digest = blake3::hash(index_dir.as_os_str().as_encoded_bytes()).to_hex();
    Ok(environment_dir("LOCALAPPDATA")?
        .join("rhumbly")
        .join("run")
        .join(&digest.as_str()[..32])
        .join("socket"))
}

fn environment_dir(name: &str) -> Result<PathBuf, DaemonError> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| DaemonError::Config(format!("{name} is not set")))
}

/// Creates a new token file at `path`, which must be in an existing directory inside the user
/// profile.
pub fn write_new_token_file(path: &Path, token: &str) -> Result<(), DaemonError> {
    check_state_location(path)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|source| DaemonError::io(path, source))?;
    if let Err(error) = file.write_all(token.as_bytes()) {
        drop(file);
        let _: io::Result<()> = fs::remove_file(path);
        return Err(DaemonError::io(path, error));
    }
    Ok(())
}

/// Any local account can reach the port, so a frame without the token ends its connection, which
/// would otherwise hold a request slot for as long as frames keep coming.
pub(crate) const CLOSE_UNAUTHENTICATED: bool = true;
