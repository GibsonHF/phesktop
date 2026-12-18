//! Test-only Windows named-pipe server and process handle counter for `rpc_ipc` unit tests.
//!
//! Kept outside `rpc_ipc` so `rpc_ipc` (including all its tests) stays `#![forbid(unsafe_code)]`.
//! Uses `windows-sys` bindings with one `SAFETY` comment per single `unsafe` operation.

use std::io::{self, Read, Write};
use std::ptr;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetHandleInformation, ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_CONNECTED,
    HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FlushFileBuffers, ReadFile, WriteFile, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

/// Server-side Windows named pipe listener for `rpc_ipc` tests.
pub(crate) struct PipeServer {
    handle: HANDLE,
}

// SAFETY: Test-only Win32 server pipe handle moved cleanly onto the fake server thread.
unsafe impl Send for PipeServer {}

impl PipeServer {
    pub(crate) fn create(path: &str, max_instances: u32) -> io::Result<Self> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is NUL-terminated UTF-16; all flags are valid byte-mode duplex pipe flags.
        let handle = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                max_instances,
                4096,
                4096,
                50,
                ptr::null(),
            )
        };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { handle })
    }

    pub(crate) fn accept(&mut self) -> io::Result<PipeServerConn> {
        // SAFETY: `self.handle` is a live server-side named pipe handle with null OVERLAPPED for sync accept.
        let ok = unsafe { ConnectNamedPipe(self.handle, ptr::null_mut()) };
        if ok == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
                return Err(err);
            }
        }
        Ok(PipeServerConn {
            handle: self.handle,
        })
    }

    pub(crate) fn accept_owned(mut self) -> io::Result<OwnedPipeConn> {
        let conn = self.accept()?;
        Ok(OwnedPipeConn {
            conn,
            _server: self,
        })
    }
}

/// Server-side connection owning its single pipe instance (for concurrent multi-instance tests).
pub(crate) struct OwnedPipeConn {
    // Field order matters: `conn` drops first (flush + disconnect) before `_server` closes handle.
    conn: PipeServerConn,
    _server: PipeServer,
}

// SAFETY: `OwnedPipeConn` uniquely owns its Win32 pipe handle and is sent to one handler thread.
unsafe impl Send for OwnedPipeConn {}

impl Read for OwnedPipeConn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.conn.read(buf)
    }
}

impl Write for OwnedPipeConn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.conn.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.conn.flush()
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        // SAFETY: `self.handle` is uniquely owned by `PipeServer` and closed once on drop.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

/// Active client connection accepted on a `PipeServer`; disconnects on drop so the next client can connect.
pub(crate) struct PipeServerConn {
    handle: HANDLE,
}

impl Read for PipeServerConn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut got = 0u32;
        // SAFETY: `self.handle` is a live connected server pipe; `buf` is valid writable memory.
        let ok = unsafe {
            ReadFile(
                self.handle,
                buf.as_mut_ptr(),
                buf.len().min(u32::MAX as usize) as u32,
                &mut got,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            let err = io::Error::last_os_error();
            if matches!(
                err.raw_os_error(),
                Some(c) if c == ERROR_BROKEN_PIPE as i32 || c == ERROR_NO_DATA as i32
            ) {
                return Ok(0);
            }
            return Err(err);
        }
        Ok(got as usize)
    }
}

impl Write for PipeServerConn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut written = 0u32;
        // SAFETY: `self.handle` is a live connected server pipe; `buf` is valid readable memory.
        let ok = unsafe {
            WriteFile(
                self.handle,
                buf.as_ptr(),
                buf.len().min(u32::MAX as usize) as u32,
                &mut written,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(written as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        // SAFETY: `self.handle` is a live connected server pipe.
        let _ = unsafe { FlushFileBuffers(self.handle) };
        Ok(())
    }
}

impl Drop for PipeServerConn {
    fn drop(&mut self) {
        // SAFETY: `self.handle` is a live connected server pipe being flushed prior to disconnect.
        let _ = unsafe { FlushFileBuffers(self.handle) };
        // SAFETY: `self.handle` is a live server pipe; disconnecting releases the client slot for reuse.
        let _ = unsafe { DisconnectNamedPipe(self.handle) };
    }
}

/// Creates a 1-instance named pipe, holds the single slot busy for `hold_for`, then optionally
/// accepts a second client and waits for it to close.
pub(crate) fn spawn_busy_single_instance_pipe(
    path: String,
    hold_for: Duration,
    accept_second: bool,
) -> (std::thread::JoinHandle<()>, std::thread::JoinHandle<()>) {
    let mut pipe = PipeServer::create(&path, 1).expect("create 1-instance pipe");
    let (tx, rx) = std::sync::mpsc::channel();
    let path_c = path.clone();

    let server = std::thread::spawn(move || {
        let first = pipe.accept().expect("accept holder");
        let _ = tx.send(());
        std::thread::sleep(hold_for);
        drop(first);
        if accept_second {
            if let Ok(mut second) = pipe.accept() {
                let mut b = [0u8; 1];
                while let Ok(n) = second.read(&mut b) {
                    if n == 0 {
                        break;
                    }
                }
            }
        }
    });

    let holder = std::thread::spawn(move || {
        let holder_file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path_c)
            .expect("holder open pipe");
        std::thread::sleep(hold_for + Duration::from_millis(50));
        drop(holder_file);
    });

    rx.recv_timeout(Duration::from_secs(2))
        .expect("busy pipe holder accepted");
    (server, holder)
}

/// Returns the current process's open kernel handle count.
///
/// Uses `GetProcessHandleCount` on Windows and falls back to probing handle slots via
/// `GetHandleInformation` under Wine (where `GetProcessHandleCount` returns 0).
pub(crate) fn process_handle_count() -> u32 {
    // SAFETY: `GetCurrentProcess` always returns the valid pseudo-handle for the calling process.
    let proc_handle = unsafe { GetCurrentProcess() };
    let mut count = 0u32;
    // SAFETY: `proc_handle` is the current-process pseudo-handle and `count` is a valid out pointer.
    let ok = unsafe { GetProcessHandleCount(proc_handle, &mut count) };
    if ok != 0 && count > 0 {
        return count;
    }
    let mut found = 0u32;
    for raw in (4usize..=0x4000).step_by(4) {
        let mut flags = 0u32;
        // SAFETY: `GetHandleInformation` safely probes a numeric handle slot and returns 0 if unused.
        if unsafe { GetHandleInformation(raw as HANDLE, &mut flags) } != 0 {
            found += 1;
        }
    }
    found
}
