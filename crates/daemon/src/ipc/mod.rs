#[cfg(not(unix))]
mod loopback;
mod rejected;
#[cfg(unix)]
mod unix;

pub(crate) use rejected::RejectedStreams;

use crate::DaemonError;
use std::{
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

/// Bound local IPC listener (Unix domain socket on Unix, loopback TCP elsewhere).
pub(crate) struct Listener {
    #[cfg(unix)]
    inner: unix::UnixEndpoint,
    #[cfg(not(unix))]
    inner: loopback::LoopbackEndpoint,
}

impl Listener {
    /// Binds the local IPC endpoint after verifying directory, symlink, and permission invariants.
    pub(crate) fn bind(socket_path: &Path) -> Result<Self, DaemonError> {
        #[cfg(unix)]
        {
            Ok(Self {
                inner: unix::bind(socket_path)?,
            })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {
                inner: loopback::bind(socket_path)?,
            })
        }
    }

    pub(crate) fn path(&self) -> &Path {
        self.inner.path()
    }

    pub(crate) fn try_accept(&self) -> io::Result<Option<Stream>> {
        self.inner.try_accept()
    }

    /// Safely removes the socket/address file if it is still the expected file type.
    pub(crate) fn cleanup(&self) {
        self.inner.cleanup();
    }
}

/// Connected local IPC byte stream.
pub(crate) enum Stream {
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
    #[cfg(not(unix))]
    Tcp(std::net::TcpStream),
}

impl Stream {
    pub(crate) fn connect(socket_path: &Path) -> Result<Self, DaemonError> {
        #[cfg(unix)]
        {
            unix::connect(socket_path)
        }
        #[cfg(not(unix))]
        {
            loopback::connect(socket_path)
        }
    }

    pub(crate) fn try_clone(&self) -> Result<Self, DaemonError> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.try_clone().map(Self::Unix).map_err(DaemonError::Ipc),
            #[cfg(not(unix))]
            Self::Tcp(stream) => stream.try_clone().map(Self::Tcp).map_err(DaemonError::Ipc),
        }
    }

    pub(crate) fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), DaemonError> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_read_timeout(timeout).map_err(DaemonError::Ipc),
            #[cfg(not(unix))]
            Self::Tcp(stream) => stream.set_read_timeout(timeout).map_err(DaemonError::Ipc),
        }
    }

    pub(crate) fn set_write_timeout(&self, timeout: Option<Duration>) -> Result<(), DaemonError> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_write_timeout(timeout).map_err(DaemonError::Ipc),
            #[cfg(not(unix))]
            Self::Tcp(stream) => stream.set_write_timeout(timeout).map_err(DaemonError::Ipc),
        }
    }

    /// Ends the sending side of a rejected connection without blocking. Returns whether the
    /// connection has to stay open while the peer's input is read.
    pub(crate) fn begin_closing(&self) -> bool {
        match self {
            #[cfg(unix)]
            Self::Unix(_) => false,
            #[cfg(not(unix))]
            Self::Tcp(stream) => {
                let _ = stream.shutdown(std::net::Shutdown::Write);
                stream.set_nonblocking(true).is_ok()
            }
        }
    }

    /// Ends a connection whose input was rejected, on the thread that serves it. Closing a TCP socket with unread input resets
    /// it, which can discard the queued error response, so read what the peer is still sending.
    /// A Unix socket delivers the response without this.
    pub(crate) fn finish_rejected(&mut self, idle: Duration, limit: Duration) {
        #[cfg(unix)]
        let _ = (idle, limit);
        #[cfg(not(unix))]
        {
            let Self::Tcp(stream) = self;
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let _ = stream.set_read_timeout(Some(idle));
            let deadline = std::time::Instant::now() + limit;
            let mut chunk = [0_u8; 8192];
            let mut remaining = crate::HARD_MAX_FRAME_BYTES;
            while remaining > 0 && std::time::Instant::now() < deadline {
                match stream.read(&mut chunk) {
                    Ok(read) if read > 0 => remaining = remaining.saturating_sub(read),
                    _ => break,
                }
            }
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.read(buf),
            #[cfg(not(unix))]
            Self::Tcp(stream) => stream.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.write(buf),
            #[cfg(not(unix))]
            Self::Tcp(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.flush(),
            #[cfg(not(unix))]
            Self::Tcp(stream) => stream.flush(),
        }
    }
}
