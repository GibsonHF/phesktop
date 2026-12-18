//! Pure-safe Unix domain socket transport for local Discord RPC on macOS and Linux.
//!
//! Compiled under `#[forbid(unsafe_code)]`:
//! - Connects non-blockingly via `rustix` (`socket`, `fcntl`, `connect`, `poll`, `socket_error`)
//!   so a full listen backlog on Linux never blocks indefinitely and respects the connect deadline.
//! - Runs reads and writes on `std::os::unix::net::UnixStream` with `set_read_timeout` and
//!   `set_write_timeout` recomputed from the remaining whole-operation deadline on every chunk.
//! - Cancels blocked reads/writes immediately from another thread by calling
//!   `shutdown(Shutdown::Both)` on a `try_clone()`d stream handle, and wakes busy-connect waits
//!   via a `Condvar`.

use std::io::{self, ErrorKind, Read};
#[cfg(not(target_os = "linux"))]
use std::io::Write;
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::fs::{fcntl_getfl, fcntl_setfl, OFlags};
use rustix::io::{fcntl_getfd, fcntl_setfd, Errno, FdFlags};
#[cfg(target_os = "linux")]
use rustix::net::SendFlags;
use rustix::net::{socket, sockopt, AddressFamily, SocketAddrUnix, SocketType};

/// Retry slice when a Unix socket reports `EAGAIN` (full listen backlog on Linux) or `EINPROGRESS`.
const CONNECT_RETRY_SLICE: Duration = Duration::from_millis(25);
/// Floor for `SO_RCVTIMEO` / `SO_SNDTIMEO` so a sub-microsecond remainder never becomes `0` (infinite).
const MIN_SOCKET_TIMEOUT: Duration = Duration::from_millis(1);

struct CancelState {
    cancelled: bool,
    active: Option<UnixStream>,
}

/// One-shot cancellation signal that wakes blocked `UnixStream` I/O via `shutdown(Shutdown::Both)`
/// and wakes busy-connect waits via a `Condvar`.
pub(super) struct CancelSignal {
    cancelled: AtomicBool,
    state: Mutex<CancelState>,
    cv: Condvar,
}

impl CancelSignal {
    pub(super) fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            state: Mutex::new(CancelState {
                cancelled: false,
                active: None,
            }),
            cv: Condvar::new(),
        }
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let active = {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            st.cancelled = true;
            st.active.take()
        };
        self.cv.notify_all();
        if let Some(stream) = active {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn wait_slice(&self, dur: Duration) {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !st.cancelled {
            let _ = self
                .cv
                .wait_timeout_while(st, dur, |s| !s.cancelled)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn register_stream(&self, stream: &UnixStream) -> io::Result<ActiveStreamGuard<'_>> {
        if self.is_cancelled() {
            return Err(io::Error::new(ErrorKind::Interrupted, "rpc I/O cancelled"));
        }
        let cloned = stream.try_clone()?;
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if st.cancelled {
            return Err(io::Error::new(ErrorKind::Interrupted, "rpc I/O cancelled"));
        }
        st.active = Some(cloned);
        Ok(ActiveStreamGuard { cancel: self })
    }
}

struct ActiveStreamGuard<'a> {
    cancel: &'a CancelSignal,
}

impl Drop for ActiveStreamGuard<'_> {
    fn drop(&mut self) {
        let mut st = self
            .cancel
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        st.active = None;
    }
}

/// Pure-safe Unix domain socket client transport.
pub(super) struct Transport {
    stream: UnixStream,
}

impl Drop for Transport {
    fn drop(&mut self) {
        // Ensure the peer observes immediate EOF even if another thread transiently held a
        // cloned handle during `CancelSignal::cancel`.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Transport {
    /// Connects to the first available `discord-ipc-{0..9}` Unix socket within `deadline`.
    pub(super) fn connect_any_slot(deadline: Instant, cancel: &CancelSignal) -> io::Result<Self> {
        let paths = candidate_socket_paths();
        connect_candidates(&paths, deadline, cancel)
    }

    /// Connects to a specific Unix domain socket path within `deadline`.
    #[cfg(test)]
    pub(super) fn connect_path(
        path: &str,
        deadline: Instant,
        cancel: &CancelSignal,
    ) -> io::Result<Self> {
        connect_candidates(&[path.to_owned()], deadline, cancel)
    }

    /// Reads exactly `buf.len()` bytes before `deadline`, cancelling promptly if `cancel` fires.
    pub(super) fn read_exact_deadline(
        &mut self,
        buf: &mut [u8],
        deadline: Instant,
        cancel: &CancelSignal,
    ) -> io::Result<()> {
        let _guard = cancel.register_stream(&self.stream)?;
        let mut done = 0usize;
        while done < buf.len() {
            if cancel.is_cancelled() {
                return Err(io::Error::new(ErrorKind::Interrupted, "rpc I/O cancelled"));
            }
            let remaining = remaining_or_timeout(deadline, "rpc read timed out")?;
            self.stream
                .set_read_timeout(Some(remaining.max(MIN_SOCKET_TIMEOUT)))?;
            match self.stream.read(&mut buf[done..]) {
                Ok(0) => {
                    if cancel.is_cancelled() {
                        return Err(io::Error::new(ErrorKind::Interrupted, "rpc I/O cancelled"));
                    }
                    return Err(io::Error::new(ErrorKind::UnexpectedEof, "IPC socket closed"));
                }
                Ok(n) => done += n,
                Err(err) => {
                    if cancel.is_cancelled() {
                        return Err(io::Error::new(ErrorKind::Interrupted, "rpc I/O cancelled"));
                    }
                    if err.kind() == ErrorKind::Interrupted {
                        continue;
                    }
                    if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
                        if remaining_or_timeout(deadline, "rpc read timed out").is_err() {
                            return Err(io::Error::new(ErrorKind::TimedOut, "rpc read timed out"));
                        }
                        continue;
                    }
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    /// Writes every byte of `buf` before `deadline`, cancelling promptly if `cancel` fires.
    pub(super) fn write_all_deadline(
        &mut self,
        buf: &[u8],
        deadline: Instant,
        cancel: &CancelSignal,
    ) -> io::Result<()> {
        let _guard = cancel.register_stream(&self.stream)?;
        let mut done = 0usize;
        while done < buf.len() {
            if cancel.is_cancelled() {
                return Err(io::Error::new(ErrorKind::Interrupted, "rpc I/O cancelled"));
            }
            let remaining = remaining_or_timeout(deadline, "rpc write timed out")?;
            self.stream
                .set_write_timeout(Some(remaining.max(MIN_SOCKET_TIMEOUT)))?;
            match write_no_sigpipe(&mut self.stream, &buf[done..]) {
                Ok(0) => {
                    if cancel.is_cancelled() {
                        return Err(io::Error::new(ErrorKind::Interrupted, "rpc I/O cancelled"));
                    }
                    return Err(io::Error::new(ErrorKind::WriteZero, "IPC socket wrote 0 bytes"));
                }
                Ok(n) => done += n,
                Err(err) => {
                    if cancel.is_cancelled() {
                        return Err(io::Error::new(ErrorKind::Interrupted, "rpc I/O cancelled"));
                    }
                    if err.kind() == ErrorKind::Interrupted {
                        continue;
                    }
                    if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
                        if remaining_or_timeout(deadline, "rpc write timed out").is_err() {
                            return Err(io::Error::new(ErrorKind::TimedOut, "rpc write timed out"));
                        }
                        continue;
                    }
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    /// Shuts down and closes the Unix socket synchronously so Discord observes EOF immediately.
    pub(super) fn close(self) {
        drop(self);
    }
}

fn write_no_sigpipe(stream: &mut UnixStream, buf: &[u8]) -> io::Result<usize> {
    #[cfg(target_os = "linux")]
    {
        rustix::net::send(&*stream, buf, SendFlags::NOSIGNAL).map_err(io::Error::from)
    }
    #[cfg(not(target_os = "linux"))]
    {
        stream.write(buf)
    }
}

fn remaining_or_timeout(deadline: Instant, msg: &'static str) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| io::Error::new(ErrorKind::TimedOut, msg))
}

fn candidate_socket_paths() -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    for var in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"] {
        if let Ok(v) = std::env::var(var) {
            let t = v.trim_end_matches('/').to_owned();
            if !t.is_empty() && !dirs.contains(&t) {
                dirs.push(t);
            }
        }
    }
    if !dirs.iter().any(|d| d == "/tmp") {
        dirs.push("/tmp".to_owned());
    }
    let mut paths = Vec::with_capacity(dirs.len() * 10);
    for dir in &dirs {
        for idx in 0..10 {
            paths.push(format!("{dir}/discord-ipc-{idx}"));
        }
    }
    paths
}

enum ConnectAttempt {
    Connected(Transport),
    InProgress(OwnedFd),
    Busy,
    Failed(io::Error),
}

fn connect_candidates(
    paths: &[String],
    deadline: Instant,
    cancel: &CancelSignal,
) -> io::Result<Transport> {
    if cancel.is_cancelled() {
        return Err(io::Error::new(ErrorKind::Interrupted, "rpc connect cancelled"));
    }
    remaining_or_timeout(deadline, "unix socket connect timed out")?;
    let mut busy: Vec<String> = Vec::new();
    let mut last_err: Option<io::Error> = None;
    for path in paths {
        if cancel.is_cancelled() {
            return Err(io::Error::new(ErrorKind::Interrupted, "rpc connect cancelled"));
        }
        match try_connect_once(path) {
            ConnectAttempt::Connected(conn) => return Ok(conn),
            ConnectAttempt::InProgress(fd) => match finish_in_progress(fd, deadline, cancel) {
                Ok(conn) => return Ok(conn),
                Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::TimedOut) => {
                    return Err(e);
                }
                Err(e) => {
                    last_err = Some(e);
                    busy.push(path.clone());
                }
            },
            ConnectAttempt::Busy => busy.push(path.clone()),
            ConnectAttempt::Failed(err) => last_err = Some(err),
        }
    }
    if busy.is_empty() {
        return Err(last_err.unwrap_or_else(|| {
            io::Error::new(ErrorKind::NotFound, "no Discord IPC socket found")
        }));
    }
    retry_busy_paths(&busy, deadline, cancel)
}

fn open_nonblocking_unix_socket() -> io::Result<OwnedFd> {
    let fd = socket(AddressFamily::UNIX, SocketType::STREAM, None).map_err(io::Error::from)?;
    let fl = fcntl_getfl(&fd).map_err(io::Error::from)?;
    fcntl_setfl(&fd, fl | OFlags::NONBLOCK).map_err(io::Error::from)?;
    let fdf = fcntl_getfd(&fd).map_err(io::Error::from)?;
    fcntl_setfd(&fd, fdf | FdFlags::CLOEXEC).map_err(io::Error::from)?;
    #[cfg(target_vendor = "apple")]
    {
        let _ = sockopt::set_socket_nosigpipe(&fd, true);
    }
    Ok(fd)
}

fn into_blocking_transport(fd: OwnedFd) -> io::Result<Transport> {
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(false)?;
    Ok(Transport { stream })
}

fn try_connect_once(path: &str) -> ConnectAttempt {
    let addr = match SocketAddrUnix::new(path) {
        Ok(a) => a,
        Err(e) => return ConnectAttempt::Failed(io::Error::from(e)),
    };
    let fd = match open_nonblocking_unix_socket() {
        Ok(f) => f,
        Err(e) => return ConnectAttempt::Failed(e),
    };
    match rustix::net::connect(&fd, &addr) {
        Ok(()) => match into_blocking_transport(fd) {
            Ok(conn) => ConnectAttempt::Connected(conn),
            Err(e) => ConnectAttempt::Failed(e),
        },
        Err(Errno::INPROGRESS) => ConnectAttempt::InProgress(fd),
        Err(Errno::AGAIN | Errno::INTR) => ConnectAttempt::Busy,
        Err(e) => ConnectAttempt::Failed(io::Error::from(e)),
    }
}

fn finish_in_progress(
    fd: OwnedFd,
    deadline: Instant,
    cancel: &CancelSignal,
) -> io::Result<Transport> {
    loop {
        if cancel.is_cancelled() {
            return Err(io::Error::new(ErrorKind::Interrupted, "rpc connect cancelled"));
        }
        let remaining = remaining_or_timeout(deadline, "unix socket connect timed out")?;
        let slice = remaining.min(CONNECT_RETRY_SLICE);
        let ts = Timespec::try_from(slice).unwrap_or(Timespec {
            tv_sec: 0,
            tv_nsec: 25_000_000,
        });
        let mut fds = [PollFd::new(&fd, PollFlags::OUT)];
        match poll(&mut fds, Some(&ts)) {
            Ok(0) => continue,
            Ok(_) => break,
            Err(Errno::INTR) => continue,
            Err(e) => return Err(io::Error::from(e)),
        }
    }
    match sockopt::socket_error(&fd).map_err(io::Error::from)? {
        Ok(()) => into_blocking_transport(fd),
        Err(e) => Err(io::Error::from(e)),
    }
}

/// Outcome of one retry round against busy Unix socket paths.
pub(super) enum BusyRound<T> {
    Connected(T),
    Busy,
    Failed(io::Error),
}

/// Production retry loop for `EAGAIN` (full Unix socket listen backlog) bounded by `deadline`
/// and interruptible by `cancel`.
pub(super) fn retry_busy_with<T>(
    deadline: Instant,
    cancel: &CancelSignal,
    mut try_round: impl FnMut(Instant) -> BusyRound<T>,
) -> io::Result<T> {
    loop {
        if cancel.is_cancelled() {
            return Err(io::Error::new(ErrorKind::Interrupted, "rpc connect cancelled"));
        }
        let remaining = remaining_or_timeout(deadline, "unix socket connect timed out")?;
        cancel.wait_slice(remaining.min(CONNECT_RETRY_SLICE));
        if cancel.is_cancelled() {
            return Err(io::Error::new(ErrorKind::Interrupted, "rpc connect cancelled"));
        }
        match try_round(deadline) {
            BusyRound::Connected(conn) => return Ok(conn),
            BusyRound::Busy => continue,
            BusyRound::Failed(err) => return Err(err),
        }
    }
}

fn retry_busy_paths(
    busy_paths: &[String],
    deadline: Instant,
    cancel: &CancelSignal,
) -> io::Result<Transport> {
    retry_busy_with(deadline, cancel, |dl| {
        let mut any_busy = false;
        let mut last_err = None;
        for path in busy_paths {
            match try_connect_once(path) {
                ConnectAttempt::Connected(conn) => return BusyRound::Connected(conn),
                ConnectAttempt::InProgress(fd) => match finish_in_progress(fd, dl, cancel) {
                    Ok(conn) => return BusyRound::Connected(conn),
                    Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::TimedOut) => {
                        return BusyRound::Failed(e);
                    }
                    Err(e) => last_err = Some(e),
                },
                ConnectAttempt::Busy => any_busy = true,
                ConnectAttempt::Failed(e) => last_err = Some(e),
            }
        }
        if any_busy {
            BusyRound::Busy
        } else {
            BusyRound::Failed(last_err.unwrap_or_else(|| {
                io::Error::new(ErrorKind::TimedOut, "unix socket connect timed out")
            }))
        }
    })
}
