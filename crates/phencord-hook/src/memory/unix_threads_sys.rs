use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

use super::unix_threads_state::{pack_gen_state, ThreadSlot, SLOT_SIGNALED};

const FUTEX_WAIT_PRIVATE: libc::c_int = 128;
const FUTEX_WAKE_PRIVATE: libc::c_int = 129;

#[inline]
pub(super) fn get_errno() -> libc::c_int {
    // SAFETY: `__errno_location` returns a valid pointer to the current thread's `errno`
    // and is async-signal-safe on Linux glibc/musl.
    unsafe { *libc::__errno_location() }
}

#[inline]
pub(super) fn set_errno(val: libc::c_int) {
    // SAFETY: `__errno_location` returns a valid pointer to the current thread's `errno`.
    unsafe {
        *libc::__errno_location() = val;
    }
}

#[inline]
pub(super) fn current_tid() -> libc::pid_t {
    // SAFETY: `SYS_gettid` is a read-only, async-signal-safe Linux syscall taking no pointers.
    unsafe { libc::syscall(libc::SYS_gettid) as libc::pid_t }
}

#[inline]
pub(super) fn tgkill(pid: libc::pid_t, tid: libc::pid_t, sig: libc::c_int) -> libc::c_int {
    // SAFETY: `SYS_tgkill` sends `sig` to thread `tid` inside `pid` without taking user locks.
    unsafe { libc::syscall(libc::SYS_tgkill, pid, tid, sig) as libc::c_int }
}

pub(super) fn sleep_micros(us: i64) {
    let ts = libc::timespec {
        tv_sec: us / 1_000_000,
        tv_nsec: (us % 1_000_000) * 1_000,
    };
    // SAFETY: `ts` is a valid initialized `timespec`; `nanosleep` uses no heap or user locks.
    unsafe {
        libc::nanosleep(&ts, std::ptr::null_mut());
    }
}

/// Blocks on `word` while `*word == expected` using a raw `SYS_futex` syscall (async-signal-safe).
#[inline]
pub(super) fn futex_wait(word: &AtomicU32, expected: u32, timeout_ns: i64) {
    let ts = libc::timespec {
        tv_sec: timeout_ns / 1_000_000_000,
        tv_nsec: timeout_ns % 1_000_000_000,
    };
    // SAFETY: `word` is an aligned 32-bit atomic in static storage, `ts` is a valid `timespec`,
    // and `SYS_futex(FUTEX_WAIT_PRIVATE)` is a raw async-signal-safe Linux kernel syscall.
    unsafe {
        libc::syscall(
            libc::SYS_futex,
            word as *const AtomicU32,
            FUTEX_WAIT_PRIVATE,
            expected,
            &ts as *const libc::timespec,
            std::ptr::null::<u32>(),
            0u32,
        );
    }
}

/// Wakes every thread waiting on `word` via `FUTEX_WAKE_PRIVATE`.
#[inline]
pub(super) fn futex_wake_all(word: &AtomicU32) {
    // SAFETY: `word` is an aligned 32-bit atomic in static storage and `FUTEX_WAKE_PRIVATE`
    // wakes waiting threads without taking user-space locks.
    unsafe {
        libc::syscall(
            libc::SYS_futex,
            word as *const AtomicU32,
            FUTEX_WAKE_PRIVATE,
            i32::MAX,
            std::ptr::null::<libc::timespec>(),
            std::ptr::null::<u32>(),
            0u32,
        );
    }
}

/// Extracts the interrupted instruction pointer from a Linux `ucontext_t`.
/// Async-signal-safe: pure read from kernel-populated signal frame.
pub(super) unsafe fn extract_pc(uctx: *mut c_void) -> usize {
    if uctx.is_null() {
        return 0;
    }
    // SAFETY: Kernel passes a valid `*mut libc::ucontext_t` to `SA_SIGINFO` handlers.
    let uc = unsafe { &*(uctx as *const libc::ucontext_t) };
    #[cfg(target_arch = "x86_64")]
    {
        uc.uc_mcontext.gregs[libc::REG_RIP as usize] as usize
    }
    #[cfg(target_arch = "aarch64")]
    {
        uc.uc_mcontext.pc as usize
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let _ = uc;
        0
    }
}

fn is_default_disposition(act: &libc::sigaction) -> bool {
    (act.sa_flags & libc::SA_SIGINFO) == 0 && act.sa_sigaction == libc::SIG_DFL
}

/// Returns true iff `sig` still has `handler` installed with `SA_SIGINFO`.
pub(super) fn is_handler_installed(sig: libc::c_int, handler: usize) -> bool {
    // SAFETY: `libc::sigaction` is POD and zero-initialized before querying.
    let mut cur: libc::sigaction = unsafe { std::mem::zeroed() };
    // SAFETY: Querying the existing disposition with NULL new action is read-only.
    if unsafe { libc::sigaction(sig, std::ptr::null(), &mut cur) } != 0 {
        return false;
    }
    (cur.sa_flags & libc::SA_SIGINFO) != 0 && cur.sa_sigaction == handler
}

/// Scans `candidates` (skipping any bit set in `blacklisted_mask`) for a signal currently at
/// `SIG_DFL` and installs `handler` with `SA_SIGINFO | SA_RESTART` without clobbering existing
/// handlers or `SIG_IGN`.
pub(super) fn find_and_install_unused_rt_signal(
    candidates: &[libc::c_int],
    handler: usize,
    blacklisted_mask: u64,
) -> Option<libc::c_int> {
    for &sig in candidates {
        if !(1..=64).contains(&sig) || (blacklisted_mask & (1u64 << (sig - 1))) != 0 {
            continue;
        }
        // SAFETY: `libc::sigaction` is POD and zero-initialized before querying.
        let mut prev: libc::sigaction = unsafe { std::mem::zeroed() };
        // SAFETY: Querying existing disposition with NULL new action is read-only.
        if unsafe { libc::sigaction(sig, std::ptr::null(), &mut prev) } != 0 {
            continue;
        }
        if !is_default_disposition(&prev) {
            continue;
        }

        // SAFETY: `libc::sigaction` is POD and populated completely before installation.
        let mut act: libc::sigaction = unsafe { std::mem::zeroed() };
        act.sa_sigaction = handler;
        act.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
        // SAFETY: `act.sa_mask` is a valid `sigset_t` initialized by `sigemptyset`.
        unsafe {
            libc::sigemptyset(&mut act.sa_mask);
        }

        // SAFETY: `old` receives the exact prior disposition atomically replaced by `sigaction`.
        let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
        // SAFETY: Installing our `SA_SIGINFO` handler on `sig` and inspecting `old`.
        if unsafe { libc::sigaction(sig, &act, &mut old) } != 0 {
            continue;
        }
        if !is_default_disposition(&old) {
            // SAFETY: `old` is the valid disposition just returned by `sigaction`.
            unsafe {
                libc::sigaction(sig, &old, std::ptr::null_mut());
            }
            continue;
        }
        return Some(sig);
    }
    None
}

/// Builds candidate RT signal numbers preferring high slots (`SIGRTMAX - 1` downward)
/// that Discord, glibc NPTL, timers, and GCs are least likely to claim.
pub(super) fn rt_signal_candidates() -> Vec<libc::c_int> {
    let rtmin = libc::SIGRTMIN();
    let rtmax = libc::SIGRTMAX();
    if rtmin <= 0 || rtmax < rtmin {
        return Vec::new();
    }

    let mut candidates = Vec::with_capacity((rtmax - rtmin + 1) as usize);
    if rtmax > rtmin + 2 {
        for sig in ((rtmin + 2)..rtmax).rev() {
            candidates.push(sig);
        }
    }
    candidates.push(rtmax);
    for sig in (rtmin..(rtmin + 2).min(rtmax)).rev() {
        candidates.push(sig);
    }
    candidates
}

fn parse_tid(name: &[u8]) -> Option<libc::pid_t> {
    if name.is_empty() {
        return None;
    }
    let mut val: i32 = 0;
    for &b in name {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add((b - b'0') as i32)?;
    }
    (val > 0).then_some(val)
}

/// Iterates numeric TIDs in `/proc/self/task` via raw `open` + `getdents64` into a stack buffer
/// (zero heap allocation, zero user locks). Returns `Err(errno)` if `/proc/self/task` fails to open.
fn for_each_proc_task_tid<F: FnMut(libc::pid_t)>(mut f: F) -> std::result::Result<(), libc::c_int> {
    let fd = loop {
        // SAFETY: Static NUL-terminated path; `open` uses no heap locks.
        let fd = unsafe {
            libc::open(
                c"/proc/self/task".as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        if fd >= 0 {
            break fd;
        }
        let err = get_errno();
        if err != libc::EINTR {
            return Err(err);
        }
    };

    let mut buf = [0u8; 4096];
    let mut read_err = None;
    loop {
        // SAFETY: `fd` is an open directory fd and `buf` is a writable stack buffer.
        let nread =
            unsafe { libc::syscall(libc::SYS_getdents64, fd, buf.as_mut_ptr(), buf.len()) };
        if nread == 0 {
            break;
        }
        if nread < 0 {
            let err = get_errno();
            if err == libc::EINTR {
                continue;
            }
            read_err = Some(err);
            break;
        }
        let nread = nread as usize;
        let mut pos = 0usize;
        while pos + 19 <= nread {
            let reclen = u16::from_ne_bytes([buf[pos + 16], buf[pos + 17]]) as usize;
            if reclen < 19 || pos + reclen > nread {
                break;
            }
            let raw_name = &buf[pos + 19..pos + reclen];
            let name_len = raw_name
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(raw_name.len());
            if let Some(tid) = parse_tid(&raw_name[..name_len]) {
                f(tid);
            }
            pos += reclen;
        }
    }

    // SAFETY: `fd` was returned by `open` above and is closed once.
    unsafe {
        libc::close(fd);
    }
    match read_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Counts sibling TIDs in `/proc/self/task` (excluding `my_tid`) using raw syscalls.
/// Returns `Err(errno)` if `/proc/self/task` cannot be read or does not contain `my_tid`.
pub(super) fn count_sibling_tids(my_tid: libc::pid_t) -> std::result::Result<usize, libc::c_int> {
    let mut siblings = 0usize;
    let mut saw_self = false;
    for_each_proc_task_tid(|tid| {
        if tid == my_tid {
            saw_self = true;
        } else {
            siblings += 1;
        }
    })?;
    if !saw_self {
        return Err(libc::ENOENT);
    }
    Ok(siblings)
}

/// Appends unseen sibling TIDs from `/proc/self/task` into `slots` (zero allocation).
/// Returns `Ok((new_count, overflowed))` or `Err(errno)` when `/proc/self/task` cannot be read.
pub(super) fn append_sibling_tids(
    slots: &[ThreadSlot],
    my_tid: libc::pid_t,
    gen: u32,
    existing: usize,
) -> std::result::Result<(usize, bool), libc::c_int> {
    let mut count = existing;
    let mut overflow = false;
    let mut saw_self = false;
    let signaled = pack_gen_state(gen, SLOT_SIGNALED);

    for_each_proc_task_tid(|tid| {
        if tid == my_tid {
            saw_self = true;
            return;
        }
        let already = (0..count).any(|i| slots[i].tid.load(Ordering::Relaxed) == tid);
        if !already {
            if count < slots.len() {
                slots[count].tid.store(tid, Ordering::Relaxed);
                slots[count].pc.store(0, Ordering::Relaxed);
                slots[count].gen_state.store(signaled, Ordering::Release);
                count += 1;
            } else {
                overflow = true;
            }
        }
    })?;

    if !saw_self {
        return Err(libc::ENOENT);
    }
    Ok((count, overflow))
}
