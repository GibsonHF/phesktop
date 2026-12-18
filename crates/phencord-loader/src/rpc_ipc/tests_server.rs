//! Pure-safe fake local Discord IPC server harness for Unix sockets and Windows named pipes.
//!
//! Compiled under `#[forbid(unsafe_code)]`; Windows named-pipe FFI lives in `crate::win_pipe_test`.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use serde_json::{json, Value};

use super::protocol::{encode_ipc_frame, IPC_OP_FRAME};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(super) fn unique_ipc_path(tag: &str) -> String {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    #[cfg(unix)]
    {
        format!("/tmp/phencord-rpc-{tag}-{pid}-{n}.sock")
    }
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\phencord-rpc-{tag}-{pid}-{n}")
    }
}

/// Reads a single Discord IPC wire frame `[op: u32 LE][len: u32 LE][json]`.
pub(super) fn read_wire_frame<R: Read>(r: &mut R) -> io::Result<(u32, Value)> {
    let mut hdr = [0u8; 8];
    r.read_exact(&mut hdr)?;
    let op = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    let val = serde_json::from_slice(&body).unwrap_or(Value::Null);
    Ok((op, val))
}

/// Writes a single Discord IPC wire frame.
pub(super) fn write_wire_frame<W: Write>(w: &mut W, op: u32, payload: &Value) -> io::Result<()> {
    let bytes = encode_ipc_frame(op, payload).expect("valid test frame");
    w.write_all(&bytes)?;
    w.flush()
}

pub(super) fn ready_frame() -> Value {
    json!({ "cmd": "DISPATCH", "evt": "READY", "data": {} })
}

pub(super) fn accepted_frame() -> Value {
    json!({ "cmd": "SET_ACTIVITY", "evt": null, "data": {} })
}

/// Bidirectional stream accepted by the fake server.
pub(super) struct ServerStream {
    #[cfg(unix)]
    inner: std::os::unix::net::UnixStream,
    #[cfg(windows)]
    inner: WinStream,
}

#[cfg(windows)]
enum WinStream {
    Borrowed(crate::win_pipe_test::PipeServerConn),
    Owned(crate::win_pipe_test::OwnedPipeConn),
}

impl Read for ServerStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(unix)]
        {
            self.inner.read(buf)
        }
        #[cfg(windows)]
        match &mut self.inner {
            WinStream::Borrowed(c) => c.read(buf),
            WinStream::Owned(c) => c.read(buf),
        }
    }
}

impl Write for ServerStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        #[cfg(unix)]
        {
            self.inner.write(buf)
        }
        #[cfg(windows)]
        match &mut self.inner {
            WinStream::Borrowed(c) => c.write(buf),
            WinStream::Owned(c) => c.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.inner.flush()
        }
        #[cfg(windows)]
        match &mut self.inner {
            WinStream::Borrowed(c) => c.flush(),
            WinStream::Owned(c) => c.flush(),
        }
    }
}

impl ServerStream {
    /// Blocks until the client closes its end (observes EOF).
    pub(super) fn wait_until_client_closes(&mut self) {
        let mut b = [0u8; 1];
        while let Ok(n) = self.read(&mut b) {
            if n == 0 {
                break;
            }
        }
    }
}

pub(super) type ConnHandler = Box<dyn FnOnce(&mut ServerStream) + Send + 'static>;

/// Scripted fake Discord IPC server accepting up to `handlers.len()` sequential connections.
pub(super) struct ScriptedServer {
    pub path: String,
    pub connect_times: Arc<Mutex<Vec<Instant>>>,
    handle: Option<JoinHandle<()>>,
}

impl ScriptedServer {
    pub(super) fn spawn(tag: &str, handlers: Vec<ConnHandler>) -> Self {
        let path = unique_ipc_path(tag);
        let connect_times = Arc::new(Mutex::new(Vec::new()));
        let times_c = Arc::clone(&connect_times);

        #[cfg(unix)]
        let listener = {
            let _ = std::fs::remove_file(&path);
            std::os::unix::net::UnixListener::bind(&path).expect("bind test unix socket")
        };
        #[cfg(windows)]
        let mut pipe =
            crate::win_pipe_test::PipeServer::create(&path, 255).expect("create test named pipe");

        let handle = std::thread::spawn(move || {
            #[cfg(unix)]
            for handler in handlers {
                let Ok((stream, _)) = listener.accept() else {
                    break;
                };
                times_c.lock().unwrap().push(Instant::now());
                let mut conn = ServerStream { inner: stream };
                handler(&mut conn);
            }
            #[cfg(windows)]
            for handler in handlers {
                let Ok(raw) = pipe.accept() else {
                    break;
                };
                times_c.lock().unwrap().push(Instant::now());
                let mut conn = ServerStream {
                    inner: WinStream::Borrowed(raw),
                };
                handler(&mut conn);
                drop(conn);
            }
        });

        Self {
            path,
            connect_times,
            handle: Some(handle),
        }
    }

    pub(super) fn join(mut self) {
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for ScriptedServer {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Concurrent multi-instance server that tracks simultaneous open connections and EOF ordering.
pub(super) struct ConcurrentServer {
    pub path: String,
    pub max_concurrent: Arc<AtomicUsize>,
    handle: Option<JoinHandle<()>>,
}

impl ConcurrentServer {
    pub(super) fn spawn(tag: &str, handlers: Vec<ConnHandler>) -> Self {
        let path = unique_ipc_path(tag);
        let active = Arc::new(AtomicUsize::new(0));
        let max_concurrent = Arc::new(AtomicUsize::new(0));
        let active_c = Arc::clone(&active);
        let max_c = Arc::clone(&max_concurrent);

        #[cfg(unix)]
        let listener = {
            let _ = std::fs::remove_file(&path);
            std::os::unix::net::UnixListener::bind(&path).expect("bind concurrent unix socket")
        };
        #[cfg(windows)]
        let mut pipes: Vec<_> = (0..handlers.len())
            .map(|_| {
                crate::win_pipe_test::PipeServer::create(&path, 255)
                    .expect("create concurrent pipe instance")
            })
            .collect();

        let handle = std::thread::spawn(move || {
            let mut workers = Vec::new();
            for handler in handlers {
                #[cfg(unix)]
                let raw_conn = {
                    let Ok((stream, _)) = listener.accept() else {
                        break;
                    };
                    stream
                };
                #[cfg(windows)]
                let raw_conn = {
                    let pipe = pipes.remove(0);
                    let Ok(owned) = pipe.accept_owned() else {
                        break;
                    };
                    owned
                };
                let cur = active_c.fetch_add(1, Ordering::SeqCst) + 1;
                max_c.fetch_max(cur, Ordering::SeqCst);
                let act_t = Arc::clone(&active_c);
                workers.push(std::thread::spawn(move || {
                    let mut conn = ServerStream {
                        #[cfg(unix)]
                        inner: raw_conn,
                        #[cfg(windows)]
                        inner: WinStream::Owned(raw_conn),
                    };
                    handler(&mut conn);
                    drop(conn);
                    act_t.fetch_sub(1, Ordering::SeqCst);
                }));
            }
            for w in workers {
                let _ = w.join();
            }
        });

        Self {
            path,
            max_concurrent,
            handle: Some(handle),
        }
    }

    pub(super) fn join(mut self) {
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for ConcurrentServer {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Serves a healthy handshake + single `SET_ACTIVITY` reply, returning the received activity JSON.
pub(super) fn serve_handshake_and_activity(stream: &mut ServerStream) -> Option<Value> {
    let _ = read_wire_frame(stream).ok()?;
    write_wire_frame(stream, IPC_OP_FRAME, &ready_frame()).ok()?;
    let (_op, req) = read_wire_frame(stream).ok()?;
    write_wire_frame(stream, IPC_OP_FRAME, &accepted_frame()).ok()?;
    Some(req)
}

/// Runs `f` on a background thread and panics if it hangs past `limit`.
pub(super) fn run_bounded<T: Send + 'static>(
    limit: std::time::Duration,
    label: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let res = f();
        let _ = tx.send(res);
    });
    match rx.recv_timeout(limit) {
        Ok(res) => {
            let _ = handle.join();
            res
        }
        Err(_) => panic!("{label}: hung past {limit:?} test harness bound"),
    }
}
