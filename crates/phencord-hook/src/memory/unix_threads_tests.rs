use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::tests::retry_tests::{spawn_spin_worker, wait_until, SAFE_RET_PATCH, SPIN_LOOP_CODE};
use super::unix_threads::ParkedThreads;
use super::unix_threads_state::park_handler_addr;
use super::unix_threads_sys::{find_and_install_unused_rt_signal, get_errno, set_errno};
use crate::memory::{write_code, TrampolinePage};
use crate::HookError;

pub(super) struct StopJoinGuard {
    stop: Arc<AtomicBool>,
    handles: Vec<thread::JoinHandle<()>>,
}

impl StopJoinGuard {
    pub(super) fn new(stop: Arc<AtomicBool>, handles: Vec<thread::JoinHandle<()>>) -> Self {
        Self { stop, handles }
    }
}

impl Drop for StopJoinGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

struct SpinGuard {
    stop: Arc<AtomicBool>,
    exited: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl SpinGuard {
    fn spawn(addr: usize) -> Self {
        let (stop, exited, handle) = spawn_spin_worker(addr);
        Self {
            stop,
            exited,
            handle: Some(handle),
        }
    }
}

impl Drop for SpinGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = wait_until(Duration::from_secs(2), || {
            self.exited.load(Ordering::Acquire)
        });
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct SleeperGuard {
    gate: SleeperGate,
    handles: Vec<thread::JoinHandle<()>>,
}

impl Drop for SleeperGuard {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.gate;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

pub(super) struct PipeWorkerGuard {
    rfd: i32,
    wfd: i32,
    handle: Option<thread::JoinHandle<()>>,
}

impl PipeWorkerGuard {
    pub(super) fn new(rfd: i32, wfd: i32, handle: thread::JoinHandle<()>) -> Self {
        Self {
            rfd,
            wfd,
            handle: Some(handle),
        }
    }
}

impl Drop for PipeWorkerGuard {
    fn drop(&mut self) {
        let wake = 1u8;
        // SAFETY: `wfd`/`rfd` are owned valid pipe fds closed once here.
        unsafe {
            let _ = libc::write(self.wfd, (&wake as *const u8).cast::<c_void>(), 1);
            libc::close(self.wfd);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        // SAFETY: `rfd` is closed once after the reader thread has exited.
        unsafe {
            libc::close(self.rfd);
        }
    }
}

extern "C" fn dummy_existing_handler(
    _sig: libc::c_int,
    _info: *mut libc::siginfo_t,
    _uctx: *mut c_void,
) {
}

pub(super) fn block_all_rt_signals() -> libc::sigset_t {
    // SAFETY: `sigset_t` is POD and initialized by `sigemptyset` before `pthread_sigmask`.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in libc::SIGRTMIN()..=libc::SIGRTMAX() {
            libc::sigaddset(&mut set, s);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    }
}

pub(super) fn unblock_sigset(set: &libc::sigset_t) {
    // SAFETY: `set` is an initialized `sigset_t`.
    unsafe {
        libc::pthread_sigmask(libc::SIG_UNBLOCK, set, std::ptr::null_mut());
    }
}

#[test]
fn signal_handler_acknowledges_waits_and_preserves_errno() {
    let _serial = super::tests::test_lock();
    let _patch = super::unix::lock_patch();
    let stop = Arc::new(AtomicBool::new(false));
    let counter = Arc::new(AtomicU64::new(0));
    let errno_clobbered = Arc::new(AtomicBool::new(false));

    let stop_c = Arc::clone(&stop);
    let counter_c = Arc::clone(&counter);
    let clobbered_c = Arc::clone(&errno_clobbered);
    let worker = thread::spawn(move || {
        set_errno(libc::ENOENT);
        while !stop_c.load(Ordering::Acquire) {
            if get_errno() != libc::ENOENT {
                clobbered_c.store(true, Ordering::Release);
            }
            counter_c.fetch_add(1, Ordering::Relaxed);
            std::hint::spin_loop();
        }
    });

    let worker_guard = StopJoinGuard::new(Arc::clone(&stop), vec![worker]);

    assert!(wait_until(Duration::from_secs(2), || {
        counter.load(Ordering::Relaxed) > 0
    }));

    let parked = ParkedThreads::suspend_others(0x1000, 16).expect("suspend_others");
    assert!(
        parked.stats().parked >= 1,
        "expected signal handler to acknowledge worker, got {:?}",
        parked.stats()
    );
    let frozen = counter.load(Ordering::Relaxed);
    thread::sleep(Duration::from_millis(15));
    let still_frozen = counter.load(Ordering::Relaxed);
    drop(parked);

    assert_eq!(frozen, still_frozen, "worker kept executing while parked");
    assert!(
        wait_until(Duration::from_secs(2), || {
            counter.load(Ordering::Relaxed) > still_frozen
        }),
        "worker did not resume after release"
    );

    drop(worker_guard);
    assert!(
        !errno_clobbered.load(Ordering::Acquire),
        "signal handler clobbered worker thread errno"
    );
}

#[test]
fn blocked_signal_sleeping_in_syscall_succeeds() {
    let _serial = super::tests::test_lock();
    let _patch = super::unix::lock_patch();

    let mut fds = [-1i32; 2];
    // SAFETY: `fds` is a valid 2-element array for `pipe`.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let (rfd, wfd) = (fds[0], fds[1]);

    let ready = Arc::new(AtomicBool::new(false));
    let ready_c = Arc::clone(&ready);
    let worker = thread::spawn(move || {
        let set = block_all_rt_signals();
        ready_c.store(true, Ordering::Release);
        let mut byte = 0u8;
        // SAFETY: `rfd` is a valid pipe read fd and `byte` is a writable stack buffer.
        let _ = unsafe { libc::read(rfd, (&mut byte as *mut u8).cast::<c_void>(), 1) };
        unblock_sigset(&set);
    });

    let _worker_guard = PipeWorkerGuard::new(rfd, wfd, worker);

    assert!(wait_until(Duration::from_secs(2), || {
        ready.load(Ordering::Acquire)
    }));
    thread::sleep(Duration::from_millis(5));

    let t0 = Instant::now();
    let parked = ParkedThreads::suspend_others(0x1000, 16).expect("syscall-blocked thread is safe");
    let elapsed = t0.elapsed();
    let stats = parked.stats();
    drop(parked);
    drop(_worker_guard);

    assert!(
        stats.blocked_in_syscall >= 1,
        "expected >= 1 blocked_in_syscall thread, got {stats:?}"
    );
    assert!(
        elapsed < Duration::from_millis(500),
        "blocked-syscall classification took too long: {elapsed:?}"
    );
}

#[test]
fn blocked_signal_running_in_userspace_fails_closed() {
    let _serial = super::tests::test_lock();
    let page = TrampolinePage::from_code(&SPIN_LOOP_CODE).expect("alloc page");
    let addr = page.as_ptr() as usize;

    let stop = Arc::new(AtomicBool::new(false));
    let ready = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let ready_c = Arc::clone(&ready);
    let worker = thread::spawn(move || {
        let set = block_all_rt_signals();
        ready_c.store(true, Ordering::Release);
        while !stop_c.load(Ordering::Acquire) {
            std::hint::spin_loop();
        }
        unblock_sigset(&set);
    });

    let _worker_guard = StopJoinGuard::new(Arc::clone(&stop), vec![worker]);

    assert!(wait_until(Duration::from_secs(2), || {
        ready.load(Ordering::Acquire)
    }));

    // SAFETY: `addr` points to a mapped executable page.
    let res = unsafe { write_code(addr, &SAFE_RET_PATCH) };
    drop(_worker_guard);

    assert!(
        matches!(res, Err(HookError::Busy { addr: a }) if a == addr),
        "running signal-blocking thread must fail closed with Busy, got {res:?}"
    );
    // SAFETY: `addr` is still mapped; verify bytes were NOT overwritten.
    let current = unsafe { std::slice::from_raw_parts(addr as *const u8, SPIN_LOOP_CODE.len()) };
    assert_eq!(current, &SPIN_LOOP_CODE, "bytes were torn on fail-closed");
}

type SleeperGate = Arc<(Mutex<bool>, Condvar)>;

fn spawn_idle_sleepers(n: usize) -> SleeperGuard {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let mut handles = Vec::with_capacity(n);
    for _ in 0..n {
        let gate_c = Arc::clone(&gate);
        handles.push(thread::spawn(move || {
            let (lock, cv) = &*gate_c;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*done {
                done = cv.wait(done).unwrap_or_else(|e| e.into_inner());
            }
        }));
    }
    thread::sleep(Duration::from_millis(20));
    SleeperGuard { gate, handles }
}

#[test]
fn many_idle_threads_and_spinner_fail_closed_fast() {
    let _serial = super::tests::test_lock();
    let _sleepers = spawn_idle_sleepers(60);

    let page = TrampolinePage::from_code(&SPIN_LOOP_CODE).expect("alloc spin page");
    let addr = page.as_ptr() as usize;
    let _spinner = SpinGuard::spawn(addr);

    let t0 = Instant::now();
    for i in 0..10 {
        // SAFETY: `addr` points to a mapped executable page.
        let res = unsafe { write_code(addr, &SAFE_RET_PATCH) };
        assert!(
            matches!(res, Err(HookError::Busy { addr: a }) if a == addr),
            "iteration {i}: write landed on spinner with 60 idle threads: {res:?}"
        );
    }
    let elapsed = t0.elapsed();
    drop(_spinner);
    drop(_sleepers);

    assert!(
        elapsed < Duration::from_secs(5),
        "10 busy writes with 60 idle threads took too long: {elapsed:?}"
    );
}

#[test]
fn many_idle_threads_succeed_without_starvation() {
    let _serial = super::tests::test_lock();
    let _sleepers = spawn_idle_sleepers(120);

    let page = TrampolinePage::from_code(&SAFE_RET_PATCH).expect("alloc page");
    let addr = page.as_ptr() as usize;

    let t0 = Instant::now();
    for i in 0..10 {
        // SAFETY: `addr` points to a mapped executable page with zero threads inside it.
        let res = unsafe { write_code(addr, &SAFE_RET_PATCH) };
        assert!(
            res.is_ok(),
            "iteration {i}: write_code starved with 120 idle threads: {res:?}"
        );
    }
    let elapsed = t0.elapsed();
    drop(_sleepers);

    assert!(
        elapsed < Duration::from_secs(2),
        "10 writes with 120 idle threads exceeded 2 s (spin starvation?): {elapsed:?}"
    );
}

#[test]
fn signal_selection_does_not_clobber_existing_handler() {
    let _serial = super::tests::test_lock();
    let _patch = super::unix::lock_patch();
    let rtmin = libc::SIGRTMIN();
    let rtmax = libc::SIGRTMAX();
    assert!(rtmax - rtmin >= 3, "need at least 4 RT signals for test");
    let sig_taken = rtmin + 1;
    let sig_free = rtmin + 2;

    let sentinel = dummy_existing_handler as *const () as usize;
    // SAFETY: Install a temporary custom handler on `sig_taken`, verify selection skips it.
    unsafe {
        let mut act: libc::sigaction = std::mem::zeroed();
        act.sa_sigaction = sentinel;
        act.sa_flags = libc::SA_SIGINFO;
        libc::sigemptyset(&mut act.sa_mask);
        assert_eq!(libc::sigaction(sig_taken, &act, std::ptr::null_mut()), 0);

        let chosen =
            find_and_install_unused_rt_signal(&[sig_taken, sig_free], park_handler_addr(), 0);
        assert_eq!(chosen, Some(sig_free));

        let mut check: libc::sigaction = std::mem::zeroed();
        assert_eq!(libc::sigaction(sig_taken, std::ptr::null(), &mut check), 0);
        assert_eq!(
            check.sa_sigaction, sentinel,
            "existing handler on sig_taken was clobbered"
        );

        let mut dfl: libc::sigaction = std::mem::zeroed();
        dfl.sa_sigaction = libc::SIG_DFL;
        libc::sigemptyset(&mut dfl.sa_mask);
        let _ = libc::sigaction(sig_taken, &dfl, std::ptr::null_mut());
        let _ = libc::sigaction(sig_free, &dfl, std::ptr::null_mut());
    }
}

#[test]
fn read_pipe_restarts_under_sa_restart() {
    let _serial = super::tests::test_lock();
    let _patch = super::unix::lock_patch();

    let mut fds = [-1i32; 2];
    // SAFETY: `fds` is a valid 2-element array for `pipe`.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let (rfd, wfd) = (fds[0], fds[1]);

    let ready = Arc::new(AtomicBool::new(false));
    let ready_c = Arc::clone(&ready);
    let reader = thread::spawn(move || {
        ready_c.store(true, Ordering::Release);
        let mut byte = 0u8;
        // SAFETY: `rfd` is a valid pipe read fd and `byte` is a writable stack buffer.
        let n = unsafe { libc::read(rfd, (&mut byte as *mut u8).cast::<c_void>(), 1) };
        (n, byte)
    });

    assert!(wait_until(Duration::from_secs(2), || {
        ready.load(Ordering::Acquire)
    }));
    thread::sleep(Duration::from_millis(5));

    for _ in 0..5 {
        let parked = ParkedThreads::suspend_others(0x1000, 16).expect("park over pipe read");
        drop(parked);
    }

    let wake = 0x5au8;
    // SAFETY: `wfd`/`rfd` are valid pipe fds closed once here.
    unsafe {
        assert_eq!(libc::write(wfd, (&wake as *const u8).cast::<c_void>(), 1), 1);
        libc::close(wfd);
    }
    let (n, byte) = reader.join().expect("join pipe reader");
    // SAFETY: `rfd` is closed once after reader exits.
    unsafe {
        libc::close(rfd);
    }
    assert_eq!(n, 1, "read(pipe) should restart cleanly under SA_RESTART");
    assert_eq!(byte, wake);
}

#[test]
fn concurrent_thread_spawns_converge() {
    let _serial = super::tests::test_lock();
    let _patch = super::unix::lock_patch();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let spawner = thread::spawn(move || {
        while !stop_c.load(Ordering::Acquire) {
            let t = thread::spawn(|| std::hint::black_box(7u32));
            let _ = t.join();
            thread::sleep(Duration::from_millis(2));
        }
    });

    let _spawner_guard = StopJoinGuard::new(Arc::clone(&stop), vec![spawner]);

    for _ in 0..10 {
        let parked = ParkedThreads::suspend_others(0x1000, 16).expect("converge with spawner");
        drop(parked);
    }
}
