//! Private Windows overlapped named-pipe I/O helper for local Discord RPC (`\\.\pipe\discord-ipc-*`).
//!
//! Isolated outside `rpc_ipc` so `rpc_ipc` stays `#![forbid(unsafe_code)]`. Every Win32 call uses
//! `windows-sys` bindings inside a single-operation `unsafe` block with an explicit `SAFETY` note,
//! and every `OVERLAPPED` struct and I/O buffer remains alive on the caller's stack until
//! `GetOverlappedResult(..., 1)` reaps the request on all paths (completion, timeout, cancel, error).

use std::io::{self, ErrorKind};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ,
    GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
use windows_sys::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

const CANCEL_WAIT_SLICE_MS: u32 = 50;

/// Owned Win32 kernel handle closed exactly once on drop.
struct OwnedHandle(HANDLE);

// SAFETY: Win32 pipe and manual-reset event handles are process-global kernel objects, not thread-affine.
unsafe impl Send for OwnedHandle {}
// SAFETY: `SetEvent`, `ResetEvent`, `WaitForSingleObject`, and `WaitForMultipleObjects` are thread-safe
// on Win32 event handles; pipe handles are only accessed mutably through `&mut WinPipe`.
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    fn new(raw: HANDLE) -> Option<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(raw))
        }
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` was validated non-null and != `INVALID_HANDLE_VALUE` in `OwnedHandle::new`
        // and is uniquely owned by `self`, so `CloseHandle` executes exactly once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// One-shot cancellation handle that immediately wakes overlapped pipe I/O and busy-pipe waits.
pub(crate) struct CancelHandle {
    cancelled: AtomicBool,
    event: Option<OwnedHandle>,
}

impl CancelHandle {
    pub(crate) fn new() -> Self {
        // SAFETY: `CreateEventW` with null security/name creates a new unnamed manual-reset event.
        let raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        Self {
            cancelled: AtomicBool::new(false),
            event: OwnedHandle::new(raw),
        }
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(ev) = &self.event {
            // SAFETY: `ev` holds a live manual-reset event handle owned by `self`.
            let _ = unsafe { SetEvent(ev.raw()) };
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn wait_slice(&self, dur: Duration) {
        let ms = dur.as_millis().clamp(1, u32::MAX as u128 - 1) as u32;
        if let Some(ev) = &self.event {
            // SAFETY: `ev` is a live event handle; `ms` is strictly `< INFINITE`.
            let _ = unsafe { WaitForSingleObject(ev.raw(), ms) };
        } else {
            std::thread::sleep(Duration::from_millis(ms as u64));
        }
    }
}

/// Overlapped Windows named-pipe client connection with per-operation deadlines and cancellation.
pub(crate) struct WinPipe {
    pipe: OwnedHandle,
    io_event: OwnedHandle,
}

impl WinPipe {
    /// Connects to the first available `\\.\pipe\discord-ipc-{0..9}` slot within `deadline`.
    pub(crate) fn connect_any_slot(deadline: Instant, cancel: &CancelHandle) -> io::Result<Self> {
        let paths: Vec<String> = (0..10)
            .map(|idx| format!(r"\\.\pipe\discord-ipc-{idx}"))
            .collect();
        connect_candidates(&paths, deadline, cancel)
    }

    /// Connects to a specific Windows named pipe path within `deadline`.
    #[cfg(test)]
    pub(crate) fn connect_path(
        path: &str,
        deadline: Instant,
        cancel: &CancelHandle,
    ) -> io::Result<Self> {
        connect_candidates(&[path.to_owned()], deadline, cancel)
    }

    /// Reads exactly `buf.len()` bytes before `deadline`, aborting promptly if `cancel` fires.
    pub(crate) fn read_exact(
        &mut self,
        buf: &mut [u8],
        deadline: Instant,
        cancel: &CancelHandle,
    ) -> io::Result<()> {
        let mut done = 0usize;
        while done < buf.len() {
            let chunk = &mut buf[done..];
            let n = self.overlapped_read(chunk, deadline, cancel)?;
            if n == 0 {
                return Err(io::Error::new(ErrorKind::UnexpectedEof, "IPC pipe closed"));
            }
            done += n;
        }
        Ok(())
    }

    /// Writes every byte of `buf` before `deadline`, aborting promptly if `cancel` fires.
    pub(crate) fn write_all(
        &mut self,
        buf: &[u8],
        deadline: Instant,
        cancel: &CancelHandle,
    ) -> io::Result<()> {
        let mut done = 0usize;
        while done < buf.len() {
            let chunk = &buf[done..];
            let n = self.overlapped_write(chunk, deadline, cancel)?;
            if n == 0 {
                return Err(io::Error::new(ErrorKind::WriteZero, "IPC pipe wrote 0 bytes"));
            }
            done += n;
        }
        Ok(())
    }

    /// Synchronously closes the pipe and I/O event handles so the server observes EOF immediately.
    pub(crate) fn close(self) {
        drop(self);
    }

    fn overlapped_read(
        &mut self,
        chunk: &mut [u8],
        deadline: Instant,
        cancel: &CancelHandle,
    ) -> io::Result<usize> {
        let remaining = prepare_wait(deadline, cancel, self.io_event.raw())?;
        let mut ov = OVERLAPPED {
            hEvent: self.io_event.raw(),
            ..OVERLAPPED::default()
        };
        let len = chunk.len().min(u32::MAX as usize) as u32;
        let mut immediate = 0u32;
        // SAFETY: `self.pipe` is a live `FILE_FLAG_OVERLAPPED` handle; `chunk` and `ov` stay pinned
        // on this stack frame until `finish_overlapped` reaps the I/O with `GetOverlappedResult(..., 1)`.
        let ok = unsafe {
            ReadFile(
                self.pipe.raw(),
                chunk.as_mut_ptr(),
                len,
                &mut immediate,
                &raw mut ov,
            )
        };
        finish_overlapped(self.pipe.raw(), self.io_event.raw(), cancel, &ov, ok, remaining, true)
    }

    fn overlapped_write(
        &mut self,
        chunk: &[u8],
        deadline: Instant,
        cancel: &CancelHandle,
    ) -> io::Result<usize> {
        let remaining = prepare_wait(deadline, cancel, self.io_event.raw())?;
        let mut ov = OVERLAPPED {
            hEvent: self.io_event.raw(),
            ..OVERLAPPED::default()
        };
        let len = chunk.len().min(u32::MAX as usize) as u32;
        let mut immediate = 0u32;
        // SAFETY: `self.pipe` is a live `FILE_FLAG_OVERLAPPED` handle; `chunk` and `ov` stay pinned
        // on this stack frame until `finish_overlapped` reaps the I/O with `GetOverlappedResult(..., 1)`.
        let ok = unsafe {
            WriteFile(
                self.pipe.raw(),
                chunk.as_ptr(),
                len,
                &mut immediate,
                &raw mut ov,
            )
        };
        finish_overlapped(self.pipe.raw(), self.io_event.raw(), cancel, &ov, ok, remaining, false)
    }
}

fn connect_candidates(
    paths: &[String],
    deadline: Instant,
    cancel: &CancelHandle,
) -> io::Result<WinPipe> {
    let mut busy: Vec<Vec<u16>> = Vec::new();
    let mut last_err: Option<io::Error> = None;
    for path in paths {
        if cancel.is_cancelled() {
            return Err(io::Error::new(ErrorKind::Interrupted, "rpc connect cancelled"));
        }
        let wide = encode_wide(path);
        match try_open_pipe(&wide) {
            Ok(conn) => return Ok(conn),
            Err(err) if os_err_is(&err, ERROR_PIPE_BUSY) => busy.push(wide),
            Err(err) => last_err = Some(err),
        }
    }
    if busy.is_empty() {
        return Err(last_err.unwrap_or_else(|| {
            io::Error::new(ErrorKind::NotFound, "no Discord IPC pipe found")
        }));
    }
    wait_and_open_busy(&busy, deadline, cancel)
}

fn encode_wide(path: &str) -> Vec<u16> {
    path.encode_utf16().chain(std::iter::once(0)).collect()
}

fn os_err_is(err: &io::Error, code: u32) -> bool {
    err.raw_os_error() == Some(code as i32)
}

fn try_open_pipe(wide_path: &[u16]) -> io::Result<WinPipe> {
    // SAFETY: `wide_path` is NUL-terminated UTF-16; `FILE_FLAG_OVERLAPPED` opens an async pipe handle.
    let raw_pipe = unsafe {
        CreateFileW(
            wide_path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            ptr::null_mut(),
        )
    };
    let pipe = OwnedHandle::new(raw_pipe).ok_or_else(io::Error::last_os_error)?;
    // SAFETY: `CreateEventW` with null security/name creates a manual-reset event for `OVERLAPPED::hEvent`.
    let raw_ev = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    let io_event = OwnedHandle::new(raw_ev).ok_or_else(io::Error::last_os_error)?;
    Ok(WinPipe { pipe, io_event })
}

fn wait_and_open_busy(
    busy_paths: &[Vec<u16>],
    deadline: Instant,
    cancel: &CancelHandle,
) -> io::Result<WinPipe> {
    loop {
        if cancel.is_cancelled() {
            return Err(io::Error::new(ErrorKind::Interrupted, "rpc connect cancelled"));
        }
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| io::Error::new(ErrorKind::TimedOut, "named pipe connect timed out"))?;
        let slice_ms = remaining.as_millis().clamp(1, CANCEL_WAIT_SLICE_MS as u128) as u32;
        let round_start = Instant::now();
        let mut any_still_exists = false;
        for wide in busy_paths {
            if cancel.is_cancelled() {
                return Err(io::Error::new(ErrorKind::Interrupted, "rpc connect cancelled"));
            }
            // SAFETY: `wide` is NUL-terminated UTF-16; `slice_ms` is in `1..=50` (never 0 or INFINITE).
            let waited = unsafe { WaitNamedPipeW(wide.as_ptr(), slice_ms) };
            if waited != 0 {
                any_still_exists = true;
                match try_open_pipe(wide) {
                    Ok(conn) => return Ok(conn),
                    Err(e) if os_err_is(&e, ERROR_PIPE_BUSY) || os_err_is(&e, ERROR_FILE_NOT_FOUND) => {
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            if !os_err_is(&io::Error::last_os_error(), ERROR_FILE_NOT_FOUND) {
                any_still_exists = true;
            }
        }
        if !any_still_exists {
            return Err(io::Error::new(ErrorKind::NotFound, "named pipe closed while busy"));
        }
        if round_start.elapsed() < Duration::from_millis(5) {
            if let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
                cancel.wait_slice(left.min(Duration::from_millis(10)));
            }
        }
    }
}

fn prepare_wait(deadline: Instant, cancel: &CancelHandle, io_event: HANDLE) -> io::Result<Duration> {
    if cancel.is_cancelled() {
        return Err(io::Error::new(ErrorKind::Interrupted, "rpc I/O cancelled"));
    }
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| io::Error::new(ErrorKind::TimedOut, "rpc I/O timed out"))?;
    // SAFETY: `io_event` is a live manual-reset event uniquely owned by the caller's `WinPipe`.
    let _ = unsafe { ResetEvent(io_event) };
    Ok(remaining)
}

fn reap_overlapped(pipe: HANDLE, ov: &OVERLAPPED) -> io::Result<usize> {
    let mut transferred = 0u32;
    // SAFETY: `pipe` is a live overlapped pipe handle and `ov` (together with its I/O buffer) stays
    // valid on the caller's stack until `GetOverlappedResult(..., 1)` returns.
    let ok = unsafe { GetOverlappedResult(pipe, &raw const *ov, &mut transferred, 1) };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(transferred as usize)
    }
}

fn finish_overlapped(
    pipe: HANDLE,
    io_event: HANDLE,
    cancel: &CancelHandle,
    ov: &OVERLAPPED,
    started_ok: i32,
    remaining: Duration,
    is_read: bool,
) -> io::Result<usize> {
    if started_ok != 0 {
        return reap_overlapped(pipe, ov).map_err(|e| map_pipe_error(e, is_read));
    }

    let err = io::Error::last_os_error();
    if !os_err_is(&err, ERROR_IO_PENDING) {
        return Err(map_pipe_error(err, is_read));
    }

    let outcome = wait_io_or_cancel(io_event, cancel, remaining);
    if outcome == WaitOutcome::Completed {
        return reap_overlapped(pipe, ov).map_err(|e| map_pipe_error(e, is_read));
    }

    // Cancel pending I/O and block in `reap_overlapped` until the OS releases `ov` and its buffer.
    // SAFETY: `pipe` is a live overlapped pipe handle and `ov` points to the pending stack request.
    let _ = unsafe { CancelIoEx(pipe, &raw const *ov) };
    let _ = reap_overlapped(pipe, ov);
    match outcome {
        WaitOutcome::Cancelled => Err(io::Error::new(ErrorKind::Interrupted, "rpc I/O cancelled")),
        WaitOutcome::TimedOut => Err(io::Error::new(ErrorKind::TimedOut, "rpc I/O timed out")),
        WaitOutcome::Failed(kind) => Err(io::Error::from(kind)),
        WaitOutcome::Completed => unreachable!(),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum WaitOutcome {
    Completed,
    Cancelled,
    TimedOut,
    Failed(ErrorKind),
}

fn wait_io_or_cancel(io_event: HANDLE, cancel: &CancelHandle, remaining: Duration) -> WaitOutcome {
    if let Some(cancel_ev) = &cancel.event {
        let handles = [io_event, cancel_ev.raw()];
        let timeout_ms = remaining.as_millis().clamp(1, u32::MAX as u128 - 1) as u32;
        // SAFETY: Both entries in `handles` are live manual-reset event handles; `timeout_ms < INFINITE`.
        match unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms) } {
            WAIT_OBJECT_0 => WaitOutcome::Completed,
            x if x == WAIT_OBJECT_0 + 1 => WaitOutcome::Cancelled,
            WAIT_TIMEOUT => WaitOutcome::TimedOut,
            _ => WaitOutcome::Failed(io::Error::last_os_error().kind()),
        }
    } else {
        let deadline = Instant::now() + remaining;
        loop {
            if cancel.is_cancelled() {
                return WaitOutcome::Cancelled;
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else {
                return WaitOutcome::TimedOut;
            };
            let slice_ms = left.as_millis().clamp(1, CANCEL_WAIT_SLICE_MS as u128) as u32;
            // SAFETY: `io_event` is a live event handle; `slice_ms` is strictly `< INFINITE`.
            match unsafe { WaitForSingleObject(io_event, slice_ms) } {
                WAIT_OBJECT_0 => return WaitOutcome::Completed,
                WAIT_TIMEOUT => continue,
                _ => return WaitOutcome::Failed(io::Error::last_os_error().kind()),
            }
        }
    }
}

fn map_pipe_error(err: io::Error, is_read: bool) -> io::Error {
    if os_err_is(&err, ERROR_BROKEN_PIPE)
        || os_err_is(&err, ERROR_NO_DATA)
        || os_err_is(&err, ERROR_PIPE_NOT_CONNECTED)
    {
        io::Error::new(
            if is_read {
                ErrorKind::UnexpectedEof
            } else {
                ErrorKind::BrokenPipe
            },
            err,
        )
    } else if os_err_is(&err, ERROR_OPERATION_ABORTED) {
        io::Error::new(ErrorKind::Interrupted, err)
    } else {
        err
    }
}
