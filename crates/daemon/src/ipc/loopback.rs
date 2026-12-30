use super::Stream;
use crate::{DaemonError, auth::ensure_secure_parent, platform};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

/// Windows retries a refused loopback connect for seconds; a live daemon accepts at once.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// Longer than any loopback socket address.
const MAX_ADDRESS_FILE: u64 = 128;
const LOCK_ATTEMPTS: u32 = 10;
const LOCK_RETRY: Duration = Duration::from_millis(10);

pub(super) struct LoopbackEndpoint {
    listener: TcpListener,
    addr_file: PathBuf,
    /// Held while the daemon lives; the operating system releases it even after a crash.
    _lock: File,
}

impl LoopbackEndpoint {
    pub(super) fn path(&self) -> &Path {
        &self.addr_file
    }

    pub(super) fn try_accept(&self) -> io::Result<Option<Stream>> {
        match self.listener.accept() {
            // A failure here concerns that one connection, not the listener.
            Ok((stream, _)) => Ok(stream
                .set_nonblocking(false)
                .and_then(|()| stream.set_nodelay(true))
                .ok()
                .map(|()| Stream::Tcp(stream))),
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                ) =>
            {
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }

    pub(super) fn cleanup(&self) {
        if let Ok(meta) = fs::symlink_metadata(&self.addr_file)
            && !meta.file_type().is_symlink()
            && meta.is_file()
        {
            let _ = fs::remove_file(&self.addr_file);
        }
    }
}

pub(super) fn bind(addr_file: &Path) -> Result<LoopbackEndpoint, DaemonError> {
    let parent = addr_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| DaemonError::Config(format!("socket path {addr_file:?} has no parent")))?;
    ensure_secure_parent(parent)?;
    let lock = lock_endpoint(addr_file)?;
    let listener = TcpListener::bind("127.0.0.1:0").map_err(DaemonError::Ipc)?;
    let addr = listener.local_addr().map_err(DaemonError::Ipc)?;
    listener.set_nonblocking(true).map_err(DaemonError::Ipc)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(addr_file)
        .and_then(|mut file| file.write_all(addr.to_string().as_bytes()))
        .map_err(|source| DaemonError::io(addr_file, source))?;
    Ok(LoopbackEndpoint {
        listener,
        addr_file: addr_file.to_path_buf(),
        _lock: lock,
    })
}

/// Takes `<socket>.lock`, which stays on disk so that every daemon locks the same file.
///
/// Clients trust the address while this lock is held exclusively, so a dead daemon's address is
/// removed first, under a shared lock: no daemon is live then, and no client believes one is.
fn lock_endpoint(addr_file: &Path) -> Result<File, DaemonError> {
    let path = lock_path(addr_file);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|source| DaemonError::io(&path, source))?;
    let lock_error = |source| DaemonError::io(&path, source);
    // A client probing for a live daemon, or another starting daemon, holds a lock for a moment,
    // so try a few times.
    for _ in 0..LOCK_ATTEMPTS {
        match file.try_lock_shared() {
            Ok(()) => {
                remove_stale_address(addr_file)?;
                file.unlock().map_err(lock_error)?;
                match file.try_lock() {
                    Ok(()) => return Ok(file),
                    Err(TryLockError::WouldBlock) => {}
                    Err(TryLockError::Error(source)) => return Err(lock_error(source)),
                }
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(source)) => return Err(lock_error(source)),
        }
        std::thread::sleep(LOCK_RETRY);
    }
    Err(DaemonError::unsafe_path(
        addr_file,
        "socket is already in use by an active daemon",
    ))
}

fn lock_path(addr_file: &Path) -> PathBuf {
    let mut path = addr_file.as_os_str().to_owned();
    path.push(".lock");
    path.into()
}

/// Fails unless a daemon holds the endpoint lock. After a crash the address file stays, and any
/// local process could take over its port and answer in the daemon's place.
fn require_live_daemon(addr_file: &Path) -> Result<(), DaemonError> {
    let not_running = || DaemonError::Ipc(io::ErrorKind::ConnectionRefused.into());
    let path = lock_path(addr_file);
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(not_running()),
        Err(error) => return Err(DaemonError::io(&path, error)),
    };
    match file.try_lock_shared() {
        Ok(()) => Err(not_running()),
        Err(TryLockError::WouldBlock) => Ok(()),
        Err(TryLockError::Error(source)) => Err(DaemonError::io(&path, source)),
    }
}

/// Removes what a dead daemon left behind, and nothing else.
fn remove_stale_address(addr_file: &Path) -> Result<(), DaemonError> {
    match fs::symlink_metadata(addr_file) {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(DaemonError::io(addr_file, err)),
    }
    // Another starting daemon may remove the same file at any point from here on.
    let raw = match read_address_file(addr_file) {
        Err(error) if is_not_found(&error) => return Ok(()),
        raw => raw?,
    };
    // Empty when a daemon died between creating and writing it.
    if !raw.is_empty() && raw.parse::<SocketAddr>().is_err() {
        return Err(DaemonError::unsafe_path(
            addr_file,
            "existing file at the socket path is not a daemon address",
        ));
    }
    match fs::remove_file(addr_file) {
        Err(source) if source.kind() != io::ErrorKind::NotFound => {
            Err(DaemonError::io(addr_file, source))
        }
        _ => Ok(()),
    }
}

fn is_not_found(error: &DaemonError) -> bool {
    matches!(error, DaemonError::Io { source, .. } if source.kind() == io::ErrorKind::NotFound)
}

fn read_address_file(addr_file: &Path) -> Result<String, DaemonError> {
    let meta =
        fs::symlink_metadata(addr_file).map_err(|source| DaemonError::io(addr_file, source))?;
    if meta.file_type().is_symlink() {
        return Err(DaemonError::unsafe_path(
            addr_file,
            "address file path must not be a symlink",
        ));
    }
    if !meta.is_file() {
        return Err(DaemonError::unsafe_path(
            addr_file,
            "address file path must be a regular file",
        ));
    }
    let mut raw = Vec::new();
    File::open(addr_file)
        .and_then(|file| file.take(MAX_ADDRESS_FILE).read_to_end(&mut raw))
        .map_err(|source| DaemonError::io(addr_file, source))?;
    Ok(String::from_utf8_lossy(&raw).trim().to_owned())
}

pub(super) fn connect(addr_file: &Path) -> Result<Stream, DaemonError> {
    // Whoever can rewrite the address can receive the token.
    platform::check_state_location(addr_file)?;
    if let Some(parent) = addr_file.parent().filter(|p| !p.as_os_str().is_empty()) {
        let parent_meta =
            fs::symlink_metadata(parent).map_err(|source| DaemonError::io(parent, source))?;
        if parent_meta.file_type().is_symlink() {
            return Err(DaemonError::unsafe_path(
                parent,
                "address file parent directory must not be a symlink",
            ));
        }
    }
    require_live_daemon(addr_file)?;
    let addr: SocketAddr = read_address_file(addr_file)?
        .parse()
        .map_err(|err| DaemonError::Protocol(format!("invalid loopback address: {err}")))?;
    if !addr.ip().is_loopback() {
        return Err(DaemonError::unsafe_path(
            addr_file,
            "refusing non-loopback daemon address",
        ));
    }
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(DaemonError::Ipc)?;
    stream.set_nodelay(true).map_err(DaemonError::Ipc)?;
    Ok(Stream::Tcp(stream))
}
