use std::cell::RefCell;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::*;
use crate::native_input::INPUT_TEST_LOCK;

static LINUX_TEST_LOCK: Mutex<()> = Mutex::new(());

struct TestGuard {
    _linux: MutexGuard<'static, ()>,
    _actions: MutexGuard<'static, ()>,
    _input: MutexGuard<'static, ()>,
    _ui_tap: crate::ui_tap::refresh_tests::TapGuard,
}

impl Drop for TestGuard {
    fn drop(&mut self) {
        UI_THREAD.store(0, Ordering::Release);
    }
}

fn lock() -> TestGuard {
    let guard = TestGuard {
        _linux: LINUX_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
        _actions: crate::actions::tests::ACTIONS_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
        _input: INPUT_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
        _ui_tap: crate::ui_tap::refresh_tests::setup(None, None),
    };
    PENDING.store(0, Ordering::Release);
    UI_THREAD.store(0, Ordering::Release);
    guard
}

fn new_epoll() -> c_int {
    let epfd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
    assert!(epfd >= 0);
    epfd
}

fn real_wait(epfd: c_int, events: *mut epoll_event, remaining: c_int) -> c_int {
    loop {
        let ready = unsafe { libc::epoll_wait(epfd, events, 8, remaining) };
        let interrupted = std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR);
        if ready >= 0 || !interrupted {
            return ready;
        }
    }
}

fn blank_events() -> [epoll_event; 8] {
    [epoll_event { events: 0, u64: 0 }; 8]
}

#[test]
fn post_needs_a_known_ui_thread() {
    let _guard = lock();
    assert!(!post(ACTIONS));
    assert!(!schedule_actions());
    assert!(!schedule_ui_tap());
    assert!(!schedule_ui_tap_after(Duration::from_millis(1)));
    assert_eq!(PENDING.load(Ordering::Acquire), 0);
    remember_ui_thread();
    assert!(on_ui_thread());
    assert!(schedule_actions());
    assert!(schedule_ui_tap());
    assert_eq!(PENDING.load(Ordering::Acquire), ACTIONS | UI_TAP);
}

#[test]
fn other_threads_are_not_the_ui_thread() {
    let _guard = lock();
    remember_ui_thread();
    assert!(on_ui_thread());
    let seen_elsewhere = std::thread::spawn(on_ui_thread).join().unwrap();
    assert!(!seen_elsewhere);
}

#[test]
fn strip_wake_events_compacts_the_rest() {
    let mut events = blank_events();
    events[0] = epoll_event { events: 1, u64: 7 };
    events[1] = epoll_event {
        events: 1,
        u64: WAKE_TOKEN,
    };
    events[2] = epoll_event { events: 4, u64: 9 };
    let kept = unsafe { strip_wake_events(events.as_mut_ptr(), 3) };
    assert_eq!(kept, 2);
    let tokens = [events[0].u64, events[1].u64];
    assert_eq!(tokens, [7, 9]);
}

#[test]
fn remaining_timeout_counts_down() {
    assert_eq!(remaining_timeout(-1, Duration::from_secs(5)), -1);
    assert_eq!(remaining_timeout(100, Duration::from_millis(30)), 70);
    assert_eq!(remaining_timeout(100, Duration::from_millis(250)), 0);
    assert_eq!(remaining_timeout(0, Duration::ZERO), 0);
}

#[test]
fn wake_from_another_thread_runs_pending_work_then_returns_real_events() {
    let _guard = lock();
    remember_ui_thread();
    let epfd = new_epoll();
    let mut pipe = [0; 2];
    assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
    let mut watch = epoll_event {
        events: libc::EPOLLIN as u32,
        u64: 42,
    };
    assert_eq!(
        unsafe { libc::epoll_ctl(epfd, libc::EPOLL_CTL_ADD, pipe[0], &mut watch) },
        0
    );
    let write_end = pipe[1];
    let poster = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        assert!(schedule_actions());
        std::thread::sleep(Duration::from_millis(40));
        unsafe { libc::write(write_end, [1u8].as_ptr().cast(), 1) };
    });
    let drained = RefCell::new(Vec::new());
    let mut events = blank_events();
    let events_ptr = events.as_mut_ptr();
    let ready = unsafe {
        wait_for_events(
            epfd,
            events_ptr,
            2000,
            |remaining| real_wait(epfd, events_ptr, remaining),
            || {
                let bits = PENDING.swap(0, Ordering::AcqRel);
                drained.borrow_mut().push(bits);
            },
        )
    };
    poster.join().unwrap();
    assert_eq!(ready, 1);
    let token = events[0].u64;
    assert_eq!(token, 42);
    assert_eq!(drained.into_inner(), vec![ACTIONS]);
    unsafe {
        libc::close(pipe[0]);
        libc::close(pipe[1]);
        libc::close(epfd);
    }
}

#[test]
fn wake_only_returns_empty_once_the_timeout_is_spent() {
    let _guard = lock();
    remember_ui_thread();
    let epfd = new_epoll();
    assert!(schedule_ui_tap());
    let drained = RefCell::new(0u32);
    let mut events = blank_events();
    let events_ptr = events.as_mut_ptr();
    let ready = unsafe {
        wait_for_events(
            epfd,
            events_ptr,
            60,
            |remaining| real_wait(epfd, events_ptr, remaining),
            || *drained.borrow_mut() |= PENDING.swap(0, Ordering::AcqRel),
        )
    };
    assert_eq!(ready, 0);
    assert_eq!(drained.into_inner(), UI_TAP);
    unsafe { libc::close(epfd) };
}

#[test]
fn delayed_post_arrives_after_the_delay() {
    let _guard = lock();
    remember_ui_thread();
    assert!(schedule_actions_after(Duration::from_millis(30)));
    assert_eq!(PENDING.load(Ordering::Acquire), 0);
    let mut waited = 0;
    while PENDING.load(Ordering::Acquire) == 0 && waited < 200 {
        std::thread::sleep(Duration::from_millis(10));
        waited += 1;
    }
    assert_eq!(PENDING.load(Ordering::Acquire), ACTIONS);
    drain_wake_fd(wake_fd().unwrap());
}
