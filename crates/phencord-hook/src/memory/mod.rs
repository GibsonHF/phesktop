#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_threads;
#[cfg(target_os = "macos")]
use macos as os;

#[cfg(all(unix, not(target_os = "macos")))]
mod unix;
#[cfg(all(unix, not(target_os = "macos")))]
mod unix_threads;
#[cfg(target_os = "linux")]
mod unix_threads_proc;
#[cfg(target_os = "linux")]
mod unix_threads_state;
#[cfg(target_os = "linux")]
mod unix_threads_sys;
#[cfg(all(test, target_os = "linux"))]
mod unix_threads_edge_tests;
#[cfg(all(test, target_os = "linux"))]
mod unix_threads_tests;
#[cfg(all(unix, not(target_os = "macos")))]
use unix as os;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
mod windows_threads;
#[cfg(target_os = "windows")]
mod windows_threads_sys;
#[cfg(all(test, target_os = "windows"))]
mod windows_threads_tests;
#[cfg(target_os = "windows")]
use windows as os;

#[cfg(all(test, any(target_os = "windows", target_os = "linux")))]
mod tests;

#[cfg(test)]
pub(crate) static HOOK_PARK_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    HOOK_PARK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

use crate::Result;

#[cfg(target_os = "windows")]
pub use os::write_pointer;
pub use os::{flush_icache, page_size, write_code};

/// Owned executable page holding relocated trampoline code.
pub struct TrampolinePage {
    ptr: *mut u8,
    len: usize,
}

unsafe impl Send for TrampolinePage {}
unsafe impl Sync for TrampolinePage {}

impl TrampolinePage {
    pub fn as_ptr(&self) -> *const u8 {
        self.ptr
    }

    /// Allocates an executable page, writes `code`, seals it executable, and flushes icache.
    pub fn from_code(code: &[u8]) -> Result<Self> {
        let ps = page_size();
        let alloc_len = code.len().div_ceil(ps).max(1) * ps;
        let ptr = os::alloc_and_write_trampoline(code, alloc_len)?;
        // SAFETY: `ptr` points to a freshly mapped executable trampoline buffer of `alloc_len >= code.len()` bytes.
        unsafe {
            flush_icache(ptr as usize, code.len());
        }
        Ok(Self {
            ptr,
            len: alloc_len,
        })
    }

    /// Allocates an executable page (preferring an address within ±2 GiB of `target` so x86-64
    /// RIP-relative instructions can re-encode directly), passes its final base VA to `build`,
    /// writes and seals the emitted bytes, and flushes icache.
    pub fn from_builder_near<F>(target: usize, max_len: usize, build: F) -> Result<Self>
    where
        F: FnOnce(usize) -> Result<Vec<u8>>,
    {
        let ps = page_size();
        let alloc_len = max_len.div_ceil(ps).max(1) * ps;
        let (ptr, code_len) = os::alloc_and_build_trampoline_near(target, alloc_len, build)?;
        // SAFETY: `ptr` points to a freshly mapped executable trampoline buffer of `alloc_len >= code_len` bytes.
        unsafe {
            flush_icache(ptr as usize, code_len);
        }
        Ok(Self {
            ptr,
            len: alloc_len,
        })
    }
}

impl Drop for TrampolinePage {
    fn drop(&mut self) {
        os::free_trampoline(self.ptr, self.len);
    }
}
