use crate::{
    DaemonConfig, DaemonError,
    auth::SessionToken,
    cancel::CancellationRegistry,
    config::ValidatedConfig,
    dispatch::{DispatchContext, dispatch_raw},
    ipc::{Listener, RejectedStreams, Stream},
    lsp_pool::LspPool,
    platform,
    wire::{ErrorCode, FrameRead, ResponseEnvelope, read_frame_until, write_frame},
};
use std::{
    io::{self, BufReader},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(10);
const BUSY_REJECT_TIMEOUT: Duration = Duration::from_millis(150);
const DRAIN_IDLE_TIMEOUT: Duration = Duration::from_millis(200);
const DRAIN_DEADLINE: Duration = Duration::from_secs(2);

/// Local warm daemon serving authenticated JSONL requests over OS-protected IPC.
pub struct DaemonServer;

impl DaemonServer {
    /// Validates `config`, binds the protected IPC endpoint, and starts serving requests.
    pub fn start(config: DaemonConfig) -> Result<DaemonHandle, DaemonError> {
        let config = config.validate()?;
        let token = SessionToken::generate()?;
        if let Some(ref token_path) = config.token_path {
            token.write_to_file(token_path)?;
        }
        let listener = Listener::bind(&config.socket_path)?;
        let socket_path = listener.path().to_path_buf();
        let repo_root = config.repo_root.clone();
        let cancellation = Arc::new(CancellationRegistry::new());
        let shutdown_flag = Arc::new(AtomicBool::new(false));
        let lsp_pool = Arc::new(LspPool::new());
        let shared = Arc::new(SharedState {
            config,
            token: token.clone(),
            cancellation: Arc::clone(&cancellation),
            shutdown_flag: Arc::clone(&shutdown_flag),
            started_at: Instant::now(),
            active_workers: AtomicUsize::new(0),
            graph_cache: Default::default(),
            lsp_pool: Arc::clone(&lsp_pool),
        });
        let thread_shared = Arc::clone(&shared);
        let accept_thread = thread::Builder::new()
            .name("rhumbly-daemon-accept".to_owned())
            .spawn(move || accept_loop(listener, thread_shared))
            .map_err(DaemonError::Ipc)?;
        Ok(DaemonHandle {
            socket_path,
            repo_root,
            token,
            cancellation,
            shutdown_flag,
            lsp_pool,
            accept_thread: Some(accept_thread),
        })
    }
}

/// Handle to a running [`DaemonServer`]; shuts down and removes the socket on drop.
pub struct DaemonHandle {
    socket_path: PathBuf,
    repo_root: PathBuf,
    token: SessionToken,
    cancellation: Arc<CancellationRegistry>,
    shutdown_flag: Arc<AtomicBool>,
    lsp_pool: Arc<LspPool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl DaemonHandle {
    /// Returns the bound socket path (or loopback address file on non-Unix).
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Returns the pinned canonical repository root.
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Returns the per-session authentication token.
    pub fn token(&self) -> &SessionToken {
        &self.token
    }

    /// Returns the shared cooperative cancellation registry.
    pub fn cancellation(&self) -> &Arc<CancellationRegistry> {
        &self.cancellation
    }

    /// Returns the shared shutdown flag.
    pub fn shutdown_flag(&self) -> &Arc<AtomicBool> {
        &self.shutdown_flag
    }

    /// Returns the warm LSP session pool owned by this daemon.
    pub fn lsp_pool(&self) -> &Arc<LspPool> {
        &self.lsp_pool
    }

    /// Returns `true` while the accept loop has not exited.
    pub fn is_running(&self) -> bool {
        self.accept_thread
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    /// Waits for the daemon accept loop and all active workers to exit.
    pub fn wait(&mut self) -> Result<(), DaemonError> {
        if let Some(handle) = self.accept_thread.take() {
            handle.join().map_err(|_| DaemonError::ServerThread)?;
        }
        Ok(())
    }

    /// Signals graceful shutdown, waits for workers to drain, and cleans up the socket.
    pub fn shutdown(mut self) -> Result<(), DaemonError> {
        self.shutdown_flag.store(true, Ordering::SeqCst);
        self.wait()
    }
}

impl Drop for DaemonHandle {
    fn drop(&mut self) {
        self.shutdown_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

struct SharedState {
    graph_cache: crate::graph::cache::GraphCache,
    config: ValidatedConfig,
    token: SessionToken,
    cancellation: Arc<CancellationRegistry>,
    shutdown_flag: Arc<AtomicBool>,
    started_at: Instant,
    active_workers: AtomicUsize,
    lsp_pool: Arc<LspPool>,
}

struct WorkerSlot {
    counter: Arc<SharedState>,
}

impl WorkerSlot {
    fn try_acquire(shared: &Arc<SharedState>) -> Option<Self> {
        let max = shared.config.max_concurrent_requests;
        shared
            .active_workers
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                (current < max).then_some(current + 1)
            })
            .ok()
            .map(|_| Self {
                counter: Arc::clone(shared),
            })
    }
}

impl Drop for WorkerSlot {
    fn drop(&mut self) {
        self.counter.active_workers.fetch_sub(1, Ordering::AcqRel);
    }
}

fn accept_loop(listener: Listener, shared: Arc<SharedState>) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    let mut last_activity = Instant::now();
    let mut rejected = RejectedStreams::default();
    while !shared.shutdown_flag.load(Ordering::Acquire) {
        reap_finished(&mut workers);
        rejected.sweep();
        match listener.try_accept() {
            Ok(Some(stream)) => {
                last_activity = Instant::now();
                dispatch_accepted(stream, &shared, &mut workers, &mut rejected);
            }
            Ok(None) => {
                if shared.active_workers.load(Ordering::Acquire) == 0
                    && last_activity.elapsed() >= shared.config.idle_timeout
                {
                    shared.shutdown_flag.store(true, Ordering::SeqCst);
                    break;
                }
                thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    for handle in workers {
        let _ = handle.join();
    }
    shared.lsp_pool.shutdown_all();
    listener.cleanup();
}

fn dispatch_accepted(
    stream: Stream,
    shared: &Arc<SharedState>,
    workers: &mut Vec<JoinHandle<()>>,
    rejected: &mut RejectedStreams,
) {
    let Some(slot) = WorkerSlot::try_acquire(shared) else {
        rejected.close(reject_busy(stream, shared.config.max_frame_bytes));
        return;
    };
    let worker_shared = Arc::clone(shared);
    match thread::Builder::new()
        .name("rhumbly-daemon-worker".to_owned())
        .spawn(move || {
            let _slot = slot;
            handle_connection(stream, &worker_shared);
        }) {
        Ok(handle) => workers.push(handle),
        Err(_) => {
            // Slot already dropped; reject without spawning extra threads.
        }
    }
}

fn reap_finished(workers: &mut Vec<JoinHandle<()>>) {
    let mut index = 0;
    while index < workers.len() {
        if workers[index].is_finished() {
            let handle = workers.swap_remove(index);
            let _ = handle.join();
        } else {
            index += 1;
        }
    }
}

fn reject_busy(mut stream: Stream, max_frame_bytes: usize) -> Stream {
    let _ = stream.set_write_timeout(Some(BUSY_REJECT_TIMEOUT));
    let resp = ResponseEnvelope::error(
        "",
        ErrorCode::Busy,
        "daemon busy: max concurrent requests reached",
    );
    let _ = write_frame(&mut stream, &resp, max_frame_bytes);
    stream
}

fn handle_connection(stream: Stream, shared: &SharedState) {
    let _ = stream.set_read_timeout(Some(shared.config.request_timeout));
    let _ = stream.set_write_timeout(Some(shared.config.request_timeout));
    let mut writer = match stream.try_clone() {
        Ok(cloned) => cloned,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    let mut authenticated = false;
    let ctx = DispatchContext {
        config: &shared.config,
        token: &shared.token,
        cancellation: &shared.cancellation,
        shutdown_flag: &shared.shutdown_flag,
        started_at: shared.started_at,
        lsp_pool: &shared.lsp_pool,
        graph_cache: &shared.graph_cache,
    };
    while !shared.shutdown_flag.load(Ordering::Acquire) {
        let deadline = Instant::now() + shared.config.request_timeout;
        match read_frame_until(
            &mut reader,
            &mut buf,
            shared.config.max_frame_bytes,
            Some(deadline),
            |r, remaining| {
                if r.buffer().is_empty() {
                    let _ = r
                        .get_ref()
                        .set_read_timeout(Some(remaining.max(Duration::from_millis(1))));
                }
            },
        ) {
            Ok(FrameRead::Eof) => break,
            Ok(FrameRead::TooLarge) => {
                let err = ResponseEnvelope::error(
                    "",
                    ErrorCode::InvalidRequest,
                    format!(
                        "frame exceeds maximum size of {} bytes",
                        shared.config.max_frame_bytes
                    ),
                );
                let _ = write_frame(&mut writer, &err, shared.config.max_frame_bytes);
                writer.finish_rejected(DRAIN_IDLE_TIMEOUT, DRAIN_DEADLINE);
                break;
            }
            Ok(FrameRead::Line) => {
                let blank = buf.iter().all(u8::is_ascii_whitespace);
                if blank && (authenticated || !platform::CLOSE_UNAUTHENTICATED) {
                    continue;
                }
                if blank {
                    break;
                }
                let (resp, presented_token) = dispatch_raw(&ctx, &buf);
                authenticated |= presented_token;
                if write_frame(&mut writer, &resp, shared.config.max_frame_bytes).is_err() {
                    break;
                }
                if !presented_token && platform::CLOSE_UNAUTHENTICATED {
                    writer.finish_rejected(DRAIN_IDLE_TIMEOUT, DRAIN_DEADLINE);
                    break;
                }
                if shared.shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}
