use crate::{DaemonError, platform};
use std::{
    fmt,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

const TOKEN_BYTES: usize = 32;
const MAX_TOKEN_LEN: usize = 256;
const MAX_TOKEN_FILE: u64 = 4096;

/// Per-session bearer secret required on every daemon request.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionToken(String);

impl SessionToken {
    /// Generates a fresh 256-bit random token encoded as 64 lowercase hex characters.
    pub fn generate() -> Result<Self, DaemonError> {
        let mut bytes = [0_u8; TOKEN_BYTES];
        platform::fill_random(&mut bytes)?;
        Ok(Self(encode_hex(&bytes)))
    }

    /// Wraps a caller-provided token after basic structural validation.
    pub fn from_string(token: impl Into<String>) -> Result<Self, DaemonError> {
        let token = token.into();
        if token.is_empty()
            || token.len() > MAX_TOKEN_LEN
            || token.bytes().any(|b| b.is_ascii_control())
        {
            return Err(DaemonError::Config(
                "session token must be 1..=256 non-control bytes".to_owned(),
            ));
        }
        Ok(Self(token))
    }

    /// Returns the raw token string for client configuration.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Verifies `candidate` in constant time against this session token.
    pub fn verify(&self, candidate: &str) -> bool {
        ct_eq(self.0.as_bytes(), candidate.as_bytes())
    }

    /// Writes the token to `path`, refusing symlinks: owner-only (`0600`) on Unix, and only inside
    /// the user profile on Windows.
    pub fn write_to_file(&self, path: &Path) -> Result<(), DaemonError> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| DaemonError::Config(format!("token path {path:?} has no parent")))?;
        ensure_secure_parent(parent)?;
        write_owner_only(path, self.0.as_bytes())
    }

    /// Reads a session token from an owner-only regular file, refusing symlinks.
    pub fn read_from_file(path: &Path) -> Result<Self, DaemonError> {
        let meta = fs::symlink_metadata(path).map_err(|source| DaemonError::io(path, source))?;
        if meta.file_type().is_symlink() {
            return Err(DaemonError::unsafe_path(
                path,
                "token path must not be a symlink",
            ));
        }
        if !meta.is_file() {
            return Err(DaemonError::unsafe_path(
                path,
                "token path must be a regular file",
            ));
        }
        platform::verify_private_file(path, &meta)?;
        let mut raw = String::new();
        fs::File::open(path)
            .and_then(|file| file.take(MAX_TOKEN_FILE).read_to_string(&mut raw))
            .map_err(|source| DaemonError::io(path, source))?;
        Self::from_string(raw.trim_end_matches(['\r', '\n']))
    }
}

impl fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionToken([REDACTED])")
    }
}

/// Constant-time byte slice equality check.
pub fn ct_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    std::hint::black_box(diff) == 0
}

fn encode_hex(bytes: &[u8; TOKEN_BYTES]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub(crate) fn ensure_secure_parent(parent: &Path) -> Result<(), DaemonError> {
    platform::check_state_location(parent)?;
    match fs::symlink_metadata(parent) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DaemonError::unsafe_path(
                    parent,
                    "runtime directory must not be a symlink",
                ));
            }
            if !meta.is_dir() {
                return Err(DaemonError::unsafe_path(
                    parent,
                    "runtime path parent must be a directory",
                ));
            }
            platform::verify_private_dir(parent, &meta)?;
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(parent)
                .map_err(|source| DaemonError::io(parent, source))?;
            let meta =
                fs::symlink_metadata(parent).map_err(|source| DaemonError::io(parent, source))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(DaemonError::unsafe_path(
                    parent,
                    "runtime directory must be a real directory",
                ));
            }
            platform::verify_private_dir(parent, &meta)
        }
        Err(error) => Err(DaemonError::io(parent, error)),
    }
}

fn write_owner_only(path: &Path, bytes: &[u8]) -> Result<(), DaemonError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DaemonError::unsafe_path(
                    path,
                    "token path must not be a symlink",
                ));
            }
            if !meta.is_file() {
                return Err(DaemonError::unsafe_path(
                    path,
                    "token path must be a regular file",
                ));
            }
            fs::remove_file(path).map_err(|source| DaemonError::io(path, source))?;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(DaemonError::io(path, err)),
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .map_err(|source| DaemonError::io(path, source))?;
    file.write_all(bytes)
        .and_then(|()| file.flush())
        .map_err(|source| DaemonError::io(path, source))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|source| DaemonError::io(path, source))?;
    }
    Ok(())
}
