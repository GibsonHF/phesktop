//! Win32 UTF-16 clipboard read/write helpers used by `native_input/windows.rs`.

use std::ffi::c_void;
use std::ptr;

use super::super::state::MAX_INPUT_BYTES;

const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 0x0002;

#[link(name = "user32")]
unsafe extern "system" {
    fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn GetClipboardData(u_format: u32) -> *mut c_void;
    fn SetClipboardData(u_format: u32, h_mem: *mut c_void) -> *mut c_void;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> *mut c_void;
    fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
    fn GlobalUnlock(h_mem: *mut c_void) -> i32;
    fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
}

/// Reads bounded UTF-16 `CF_UNICODETEXT` from the Win32 clipboard.
///
/// # Safety
/// `hwnd` must be null or a valid window handle owned by the calling thread.
pub(super) unsafe fn read_clipboard(hwnd: *mut c_void) -> Option<String> {
    // SAFETY: Opens, reads bounded UTF-16 `CF_UNICODETEXT` under `GlobalLock`, unlocks, and closes clipboard.
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return None;
        }
        let out = (|| {
            let h = GetClipboardData(CF_UNICODETEXT);
            if h.is_null() {
                return None;
            }
            let p = GlobalLock(h).cast::<u16>();
            if p.is_null() {
                return None;
            }
            let max_units = MAX_INPUT_BYTES * 2;
            let mut len = 0usize;
            while len < max_units && *p.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(p, len);
            let text = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(h);
            Some(text)
        })();
        let _ = CloseClipboard();
        out
    }
}

/// Writes NUL-terminated UTF-16 text to the Win32 clipboard.
///
/// # Safety
/// `hwnd` must be null or a valid window handle owned by the calling thread.
pub(in crate::native_input) unsafe fn write_clipboard(hwnd: *mut c_void, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let bytes = wide.len().saturating_mul(2);
    // SAFETY: Copies NUL-terminated UTF-16 into `GMEM_MOVEABLE` buffer and transfers ownership to clipboard on success.
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return;
        }
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if !hmem.is_null() {
            let dst = GlobalLock(hmem).cast::<u16>();
            if !dst.is_null() {
                ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
                let _ = GlobalUnlock(hmem);
                let _ = EmptyClipboard();
                if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
                    let _ = GlobalFree(hmem);
                }
            } else {
                let _ = GlobalFree(hmem);
            }
        }
        let _ = CloseClipboard();
    }
}
