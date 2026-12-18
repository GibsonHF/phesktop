#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

#[cfg(all(test, target_os = "linux"))]
use super::unix_threads::record_last_park_attempts;
use super::unix_threads::ParkedThreads;
#[cfg(target_os = "linux")]
use super::unix_threads_state::warn_unknown_blocked_once;
use crate::{HookError, Result};

static PATCH_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
static MID_WRITE_PROBE: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
pub(super) fn set_mid_write_probe(hook: Option<fn()>) {
    let addr = hook.map_or(0, |f| f as usize);
    MID_WRITE_PROBE.store(addr, Ordering::Release);
}

#[cfg(test)]
fn run_mid_write_probe() {
    let addr = MID_WRITE_PROBE.load(Ordering::Acquire);
    if addr != 0 {
        // SAFETY: `addr` was stored from a valid `fn()` pointer in `set_mid_write_probe`.
        let f: fn() = unsafe { std::mem::transmute(addr) };
        f();
    }
}

#[cfg(test)]
pub(super) fn lock_patch() -> std::sync::MutexGuard<'static, ()> {
    PATCH_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn page_size() -> usize {
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

/// Flips page protection to RWX, copies `bytes`, restores RX, and flushes icache with zero
/// heap allocations or user locks so it is safe to run while sibling threads are parked.
unsafe fn write_code_locked(target: usize, bytes: &[u8], start: usize, len: usize) -> Result<()> {
    // SAFETY: Caller guarantees `[start, start + len)` covers mapped executable pages.
    let rc = unsafe {
        libc::mprotect(
            start as *mut std::ffi::c_void,
            len,
            libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
        )
    };
    if rc != 0 {
        return Err(HookError::MemoryProtect {
            addr: target,
            code: rc,
        });
    }

    // SAFETY: `target` was just made RWX by `mprotect` and covers `bytes.len()` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), target as *mut u8, bytes.len());
    }
    #[cfg(test)]
    run_mid_write_probe();

    // SAFETY: Restoring RX protection on the page range we just made RWX.
    let rc = unsafe {
        libc::mprotect(
            start as *mut std::ffi::c_void,
            len,
            libc::PROT_READ | libc::PROT_EXEC,
        )
    };
    // SAFETY: Caller guarantees `target..target+bytes.len()` is valid mapped code memory.
    unsafe {
        flush_icache(target, bytes.len());
    }
    if rc != 0 {
        return Err(HookError::MemoryProtect {
            addr: target,
            code: rc,
        });
    }

    Ok(())
}

/// Writes `bytes` into executable code memory at `target` and invalidates the icache.
///
/// # Safety
/// `target` must point to valid mapped executable memory covering `bytes.len()` bytes.
pub unsafe fn write_code(target: usize, bytes: &[u8]) -> Result<()> {
    let _guard = PATCH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ps = page_size();
    let start = target & !(ps - 1);
    let end = (target + bytes.len() + ps - 1) & !(ps - 1);
    let len = end - start;

    // Park sibling threads and verify none is executing inside `[target, target + bytes.len())`.
    let parked = ParkedThreads::suspend_others(target, bytes.len())?;
    // SAFETY: Sibling threads are parked outside `[target, target + bytes.len())` and caller
    // guarantees `[start, start + len)` covers mapped executable code memory.
    let res = unsafe { write_code_locked(target, bytes, start, len) };
    let stats = parked.stats();
    let park_start = parked.park_start();
    // Release all parked threads BEFORE logging or allocating.
    drop(parked);
    #[cfg(all(test, target_os = "linux"))]
    record_last_park_attempts(stats.attempts);
    let stopped_us = park_start.elapsed().as_micros();

    #[cfg(target_os = "linux")]
    warn_unknown_blocked_once(&stats.unknown_blocked[..stats.unknown_blocked_len], target);

    if res.is_err() || stats.fallback {
        log::warn!(
            "hook: write_code target={target:#x} len={} ok={} parked={} blocked_in_syscall={} unknown_blocked={} fallback={} attempts={} stopped_us={stopped_us}",
            bytes.len(),
            res.is_ok(),
            stats.parked,
            stats.blocked_in_syscall,
            stats.unknown_blocked_len,
            stats.fallback,
            stats.attempts
        );
    } else {
        log::debug!(
            "hook: write_code target={target:#x} len={} parked={} blocked_in_syscall={} attempts={} stopped_us={stopped_us}",
            bytes.len(),
            stats.parked,
            stats.blocked_in_syscall,
            stats.attempts
        );
    }

    res
}

fn within_rip_range(target: usize, candidate: usize) -> bool {
    const MAX_DIST: usize = 0x7800_0000;
    target.abs_diff(candidate) <= MAX_DIST
}

fn alloc_rw_near(target: usize, alloc_len: usize) -> Result<*mut u8> {
    let ps = page_size();
    let base = target & !(ps - 1);
    const DELTAS: [usize; 12] = [
        0x0100_0000,
        0x0400_0000,
        0x1000_0000,
        0x2000_0000,
        0x3000_0000,
        0x4000_0000,
        0x5000_0000,
        0x6000_0000,
        0x6800_0000,
        0x7000_0000,
        0x7400_0000,
        0x0040_0000,
    ];
    for delta in DELTAS {
        for hint in [base.saturating_add(delta), base.saturating_sub(delta)] {
            if hint < 0x10000 {
                continue;
            }
            // SAFETY: Anonymous private RW `mmap` with non-fixed hint cannot overwrite existing mappings.
            let ptr = unsafe {
                libc::mmap(
                    hint as *mut std::ffi::c_void,
                    alloc_len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            if ptr == libc::MAP_FAILED {
                continue;
            }
            if within_rip_range(target, ptr as usize) {
                return Ok(ptr.cast::<u8>());
            }
            // SAFETY: `ptr` was just returned by `mmap` with length `alloc_len`.
            unsafe {
                libc::munmap(ptr, alloc_len);
            }
        }
    }
    // SAFETY: Unconstrained anonymous private RW `mmap` fallback (>2 GiB thunks handle arbitrary addresses).
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            alloc_len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(HookError::TrampolineAlloc);
    }
    Ok(ptr.cast::<u8>())
}

pub fn alloc_and_build_trampoline_near<F>(
    target: usize,
    alloc_len: usize,
    build: F,
) -> Result<(*mut u8, usize)>
where
    F: FnOnce(usize) -> Result<Vec<u8>>,
{
    let ptr = alloc_rw_near(target, alloc_len)?;
    let code = match build(ptr as usize) {
        Ok(c) if c.len() <= alloc_len => c,
        Ok(_) => {
            free_trampoline(ptr, alloc_len);
            return Err(HookError::TrampolineAlloc);
        }
        Err(e) => {
            free_trampoline(ptr, alloc_len);
            return Err(e);
        }
    };
    // SAFETY: `ptr` is a freshly mapped RW region of `alloc_len >= code.len()` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), ptr, code.len());
        let rc = libc::mprotect(ptr.cast(), alloc_len, libc::PROT_READ | libc::PROT_EXEC);
        if rc != 0 {
            libc::munmap(ptr.cast(), alloc_len);
            return Err(HookError::MemoryProtect {
                addr: ptr as usize,
                code: rc,
            });
        }
    }
    Ok((ptr, code.len()))
}

pub fn alloc_and_write_trampoline(code: &[u8], alloc_len: usize) -> Result<*mut u8> {
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            alloc_len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(HookError::TrampolineAlloc);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), ptr.cast::<u8>(), code.len());
        let rc = libc::mprotect(ptr, alloc_len, libc::PROT_READ | libc::PROT_EXEC);
        if rc != 0 {
            libc::munmap(ptr, alloc_len);
            return Err(HookError::MemoryProtect {
                addr: ptr as usize,
                code: rc,
            });
        }
    }
    Ok(ptr.cast::<u8>())
}

pub fn free_trampoline(ptr: *mut u8, len: usize) {
    unsafe {
        libc::munmap(ptr.cast(), len);
    }
}

/// Invalidates the instruction cache covering `[addr, addr + len)`.
///
/// # Safety
/// `[addr, addr + len)` must be valid mapped readable/executable memory.
pub unsafe fn flush_icache(addr: usize, len: usize) {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: Caller guarantees `[addr, addr + len)` is valid mapped memory; cache maintenance
    // instructions (`dc cvau`, `ic ivau`) only clean/invalidate cache lines covering that range.
    unsafe {
        if len == 0 {
            return;
        }
        let ctr: u64;
        core::arch::asm!(
            "mrs {0}, ctr_el0",
            out(reg) ctr,
            options(nomem, nostack, preserves_flags)
        );
        let dline = (4usize << ((ctr >> 16) & 0xf)).max(16);
        let iline = (4usize << (ctr & 0xf)).max(16);

        let end = addr.saturating_add(len);
        let mut cur = addr & !(dline - 1);
        while cur < end {
            core::arch::asm!("dc cvau, {0}", in(reg) cur, options(nostack, preserves_flags));
            cur = cur.saturating_add(dline);
        }
        core::arch::asm!("dsb ish", options(nostack, preserves_flags));
        cur = addr & !(iline - 1);
        while cur < end {
            core::arch::asm!("ic ivau, {0}", in(reg) cur, options(nostack, preserves_flags));
            cur = cur.saturating_add(iline);
        }
        core::arch::asm!("dsb ish; isb", options(nostack, preserves_flags));
    }
    #[cfg(not(target_arch = "aarch64"))]
    let _ = (addr, len);
}
