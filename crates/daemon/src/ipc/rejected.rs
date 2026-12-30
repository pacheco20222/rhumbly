//! Connections turned away because every request slot is taken. The accept thread owns them and
//! reads them without blocking, so that callers who stay connected cannot delay anyone else.
//!
//! Closing a TCP socket with unread input resets it, which can discard the queued error response.
//! Each connection therefore stays open until its peer is done, within the limits below. A Unix
//! socket delivers the response without this, so it is closed at once.

use super::Stream;
use std::{
    collections::VecDeque,
    io::{self, Read},
    time::{Duration, Instant},
};

/// The oldest connection makes room for a new one, so a new caller always gets its response.
const MAX_OPEN: usize = 32;
const MAX_OPEN_TIME: Duration = Duration::from_secs(2);
/// Reads per connection in one sweep, so that a fast sender cannot hold the accept thread.
const READS_PER_SWEEP: usize = 8;

#[derive(Default)]
pub(crate) struct RejectedStreams {
    open: VecDeque<(Stream, Instant)>,
}

impl RejectedStreams {
    /// Takes a connection whose error response has been written.
    pub(crate) fn close(&mut self, stream: Stream) {
        if !stream.begin_closing() {
            return;
        }
        if self.open.len() >= MAX_OPEN {
            self.open.pop_front();
        }
        self.open
            .push_back((stream, Instant::now() + MAX_OPEN_TIME));
    }

    /// Reads what has arrived and drops the connections that are finished or out of time.
    pub(crate) fn sweep(&mut self) {
        let now = Instant::now();
        self.open
            .retain_mut(|(stream, deadline)| now < *deadline && still_sending(stream));
    }
}

fn still_sending(stream: &mut Stream) -> bool {
    let mut chunk = [0_u8; 8192];
    for _ in 0..READS_PER_SWEEP {
        match stream.read(&mut chunk) {
            Ok(0) => return false,
            Ok(_) => {}
            Err(error) => return error.kind() == io::ErrorKind::WouldBlock,
        }
    }
    true
}
