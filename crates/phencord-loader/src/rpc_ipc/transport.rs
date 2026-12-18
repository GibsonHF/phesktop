//! Platform-independent RPC IPC transport types, deadlines, and cancellation facade.
//!
//! Pure safe Rust (`#[forbid(unsafe_code)]`). Delegates to `transport_unix` on macOS/Linux
//! (pure safe `UnixStream` + `rustix`) and `crate::win_pipe` on Windows (isolated FFI module).

use std::io::{self, ErrorKind};
use std::time::{Duration, Instant};

#[cfg(unix)]
use super::transport_unix as imp;
#[cfg(windows)]
use crate::win_pipe as imp;

/// Per-operation deadlines for the local Discord RPC transport.
#[derive(Clone, Copy, Debug)]
pub(super) struct RpcTimeouts {
    /// Max wait for connecting to a busy local IPC pipe / socket.
    pub connect: Duration,
    /// Max wait for the handshake reply (`READY` / `CLOSE`).
    ///
    /// Discord throttles connects per application ID after a burst of 2 to 1 per 30 s and delays
    /// queued handshakes, plus an OAuth RPC metadata lookup. 35 s covers one throttle refill window
    /// plus lookup latency while still bounding a wedged pipe; cancellation aborts immediately.
    pub handshake_read: Duration,
    /// Max whole-frame wait for a `SET_ACTIVITY` reply.
    ///
    /// Discord resolves external image URLs via `/applications/<id>/external-assets` synchronously
    /// before answering `SET_ACTIVITY`, so this deadline is longer than `ping_read` to avoid
    /// spurious timeouts and duplicate presence entries on slow asset lookups.
    pub set_activity_read: Duration,
    /// Max whole-frame wait for local in-memory keepalive `PING` replies.
    pub ping_read: Duration,
    /// Max wait to write a single IPC frame.
    pub write: Duration,
    /// Total budget to send clear-activity + `CLOSE` when shutting down a healthy connection.
    pub close: Duration,
}

impl RpcTimeouts {
    pub(super) const PRODUCTION: Self = Self {
        connect: Duration::from_secs(2),
        handshake_read: Duration::from_secs(35),
        set_activity_read: Duration::from_secs(20),
        ping_read: Duration::from_secs(5),
        write: Duration::from_secs(2),
        close: Duration::from_millis(500),
    };
}

/// Target local IPC endpoint for `IpcConn`.
#[derive(Clone, Debug)]
pub(super) enum RpcEndpoint {
    /// Scan the standard Discord IPC slots (`discord-ipc-0..9`).
    DefaultSlots,
    /// Connect to a specific named pipe or Unix socket path (tests).
    #[cfg(test)]
    Path(String),
}

/// Result of attempting to open and handshake a Discord local RPC connection.
#[derive(Debug)]
pub(super) enum ConnectError {
    /// Discord answered with a `CLOSE` or `ERROR` frame refusing the application.
    Refused(String),
    /// Aborted immediately by `CancelSignal` (plugin disabled or app ID changed).
    Cancelled,
    /// Transport failure or timeout (missing/busy pipe, handshake timeout, EOF, I/O error).
    Transport(io::Error),
}

impl ConnectError {
    pub(super) fn from_io(err: io::Error, cancel: &CancelSignal) -> Self {
        if cancel.is_cancelled() || err.kind() == ErrorKind::Interrupted {
            Self::Cancelled
        } else {
            Self::Transport(err)
        }
    }
}

/// One-shot cancellation signal shared between the controller and the IPC worker.
pub(super) struct CancelSignal {
    #[cfg(unix)]
    inner: imp::CancelSignal,
    #[cfg(windows)]
    inner: imp::CancelHandle,
}

impl CancelSignal {
    pub(super) fn new() -> Self {
        Self {
            #[cfg(unix)]
            inner: imp::CancelSignal::new(),
            #[cfg(windows)]
            inner: imp::CancelHandle::new(),
        }
    }

    pub(super) fn cancel(&self) {
        self.inner.cancel();
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
}

/// Bounded, cancellable local IPC byte stream.
pub(super) struct Transport {
    #[cfg(unix)]
    inner: imp::Transport,
    #[cfg(windows)]
    inner: imp::WinPipe,
}

impl Transport {
    pub(super) fn connect(
        endpoint: &RpcEndpoint,
        deadline: Instant,
        cancel: &CancelSignal,
    ) -> io::Result<Self> {
        let inner = match endpoint {
            RpcEndpoint::DefaultSlots => {
                #[cfg(unix)]
                {
                    imp::Transport::connect_any_slot(deadline, &cancel.inner)?
                }
                #[cfg(windows)]
                {
                    imp::WinPipe::connect_any_slot(deadline, &cancel.inner)?
                }
            }
            #[cfg(test)]
            RpcEndpoint::Path(path) => {
                #[cfg(unix)]
                {
                    imp::Transport::connect_path(path, deadline, &cancel.inner)?
                }
                #[cfg(windows)]
                {
                    imp::WinPipe::connect_path(path, deadline, &cancel.inner)?
                }
            }
        };
        Ok(Self { inner })
    }

    pub(super) fn read_exact_deadline(
        &mut self,
        buf: &mut [u8],
        deadline: Instant,
        cancel: &CancelSignal,
    ) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.inner.read_exact_deadline(buf, deadline, &cancel.inner)
        }
        #[cfg(windows)]
        {
            self.inner.read_exact(buf, deadline, &cancel.inner)
        }
    }

    pub(super) fn write_all_deadline(
        &mut self,
        buf: &[u8],
        deadline: Instant,
        cancel: &CancelSignal,
    ) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.inner.write_all_deadline(buf, deadline, &cancel.inner)
        }
        #[cfg(windows)]
        {
            self.inner.write_all(buf, deadline, &cancel.inner)
        }
    }

    /// Synchronously closes the underlying OS pipe or socket so Discord observes EOF immediately.
    pub(super) fn close(self) {
        self.inner.close();
    }
}
