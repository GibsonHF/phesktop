use std::ffi::{c_int, c_void, CStr};
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use libc::epoll_event;

const ACTIONS: u32 = 1;
const UI_TAP: u32 = 1 << 1;
const UI_TAP_TRAILING: u32 = 1 << 2;
const UI_REFRESH: u32 = 1 << 3;

const WAKE_TOKEN: u64 = 0x5048_4357_414B_4531;

static PENDING: AtomicU32 = AtomicU32::new(0);
static UI_THREAD: AtomicUsize = AtomicUsize::new(0);
static WAKE_FD: OnceLock<c_int> = OnceLock::new();

#[cfg_attr(test, allow(dead_code))]
type EpollWaitFn = unsafe extern "C" fn(c_int, *mut epoll_event, c_int, c_int) -> c_int;

fn wake_fd() -> Option<c_int> {
    let fd =
        WAKE_FD.get_or_init(|| unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) });
    (*fd >= 0).then_some(*fd)
}

pub fn remember_ui_thread() {
    UI_THREAD.store(unsafe { libc::pthread_self() } as usize, Ordering::Release);
    let _ = wake_fd();
}

pub(super) fn on_ui_thread() -> bool {
    let ui = UI_THREAD.load(Ordering::Acquire);
    ui != 0 && ui == unsafe { libc::pthread_self() } as usize
}

pub fn off_ui_thread() -> bool {
    UI_THREAD.load(Ordering::Acquire) != 0 && !on_ui_thread()
}

fn post(bit: u32) -> bool {
    if UI_THREAD.load(Ordering::Acquire) == 0 {
        return false;
    }
    let Some(fd) = wake_fd() else {
        return false;
    };
    PENDING.fetch_or(bit, Ordering::AcqRel);
    let one = 1u64;
    unsafe { libc::write(fd, (&raw const one).cast::<c_void>(), size_of::<u64>()) };
    true
}

fn post_after(bit: u32, delay: Duration) -> bool {
    if UI_THREAD.load(Ordering::Acquire) == 0 {
        return false;
    }
    std::thread::Builder::new()
        .name("phencord-ui-wake".to_owned())
        .spawn(move || {
            std::thread::sleep(delay);
            post(bit);
        })
        .is_ok()
}

pub fn schedule_actions() -> bool {
    post(ACTIONS)
}

pub fn schedule_actions_after(delay: Duration) -> bool {
    post_after(ACTIONS, delay)
}

pub fn schedule_ui_tap() -> bool {
    post(UI_TAP)
}

pub fn schedule_ui_tap_after(delay: Duration) -> bool {
    post_after(UI_TAP_TRAILING, delay)
}

pub fn schedule_ui_refresh() {
    post(UI_REFRESH);
}

#[cfg_attr(test, allow(dead_code))]
fn run_guarded(job: impl FnOnce()) {
    let _ = panic::catch_unwind(AssertUnwindSafe(job));
}

#[cfg_attr(test, allow(dead_code))]
pub(super) fn run_pending() {
    let bits = PENDING.swap(0, Ordering::AcqRel);
    if bits & ACTIONS != 0 {
        run_guarded(crate::actions::on_ui_thread);
    }
    if bits & UI_TAP != 0 {
        run_guarded(crate::ui_tap::on_ui_thread);
    }
    if bits & UI_TAP_TRAILING != 0 {
        run_guarded(crate::ui_tap::on_trailing);
    }
    if bits & UI_REFRESH != 0 {
        run_guarded(crate::settings::refresh_cached_ui);
    }
}

fn register_wake_fd(epfd: c_int, fd: c_int) {
    let mut event = epoll_event {
        events: libc::EPOLLIN as u32,
        u64: WAKE_TOKEN,
    };
    unsafe { libc::epoll_ctl(epfd, libc::EPOLL_CTL_ADD, fd, &mut event) };
}

fn drain_wake_fd(fd: c_int) {
    let mut count = 0u64;
    unsafe { libc::read(fd, (&raw mut count).cast::<c_void>(), size_of::<u64>()) };
}

unsafe fn strip_wake_events(events: *mut epoll_event, count: usize) -> usize {
    let mut kept = 0;
    for index in 0..count {
        let event = unsafe { events.add(index).read_unaligned() };
        if event.u64 == WAKE_TOKEN {
            continue;
        }
        unsafe { events.add(kept).write_unaligned(event) };
        kept += 1;
    }
    kept
}

fn remaining_timeout(timeout: c_int, elapsed: Duration) -> c_int {
    if timeout < 0 {
        return -1;
    }
    let spent = c_int::try_from(elapsed.as_millis()).unwrap_or(c_int::MAX);
    timeout.saturating_sub(spent).max(0)
}

unsafe fn wait_for_events(
    epfd: c_int,
    events: *mut epoll_event,
    timeout: c_int,
    wait: impl Fn(c_int) -> c_int,
    drain: impl Fn(),
) -> c_int {
    let Some(fd) = wake_fd() else {
        return wait(timeout);
    };
    register_wake_fd(epfd, fd);
    let started = Instant::now();
    loop {
        if PENDING.load(Ordering::Acquire) != 0 {
            drain();
        }
        let remaining = remaining_timeout(timeout, started.elapsed());
        let ready = wait(remaining);
        let Ok(count) = usize::try_from(ready) else {
            return ready;
        };
        let kept = unsafe { strip_wake_events(events, count) };
        if kept == count {
            return ready;
        }
        drain_wake_fd(fd);
        if kept > 0 {
            return kept as c_int;
        }
        if timeout >= 0 && remaining_timeout(timeout, started.elapsed()) == 0 {
            return 0;
        }
    }
}

#[cfg_attr(test, allow(dead_code))]
fn real_epoll_wait() -> Option<EpollWaitFn> {
    static REAL: AtomicUsize = AtomicUsize::new(0);
    let mut addr = REAL.load(Ordering::Relaxed);
    if addr == 0 {
        const NAME: &CStr = c"epoll_wait";
        addr = unsafe { libc::dlsym(libc::RTLD_NEXT, NAME.as_ptr()) } as usize;
        REAL.store(addr, Ordering::Relaxed);
    }
    (addr != 0).then(|| unsafe { std::mem::transmute::<usize, EpollWaitFn>(addr) })
}

#[cfg(not(test))]
#[no_mangle]
pub unsafe extern "C" fn epoll_wait(
    epfd: c_int,
    events: *mut epoll_event,
    maxevents: c_int,
    timeout: c_int,
) -> c_int {
    let Some(real) = real_epoll_wait() else {
        unsafe { *libc::__errno_location() = libc::ENOSYS };
        return -1;
    };
    if !on_ui_thread() {
        return unsafe { real(epfd, events, maxevents, timeout) };
    }
    unsafe {
        wait_for_events(
            epfd,
            events,
            timeout,
            |remaining| real(epfd, events, maxevents, remaining),
            run_pending,
        )
    }
}

#[cfg(test)]
#[path = "linux_tests.rs"]
mod tests;
