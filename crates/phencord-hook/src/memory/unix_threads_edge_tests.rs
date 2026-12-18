use std::ffi::c_void;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use super::tests::retry_tests::{spawn_spin_worker, wait_until, SAFE_RET_PATCH, SPIN_LOOP_CODE};
use super::unix_threads::{set_after_pass1_hook, ParkedThreads};
use super::unix_threads_proc::{
    classify_non_responder, parse_status_masks, parse_syscall_state, NonResponderState, ThreadComm,
};
use super::unix_threads_state::{
    active_park_signal, set_after_claim_hook, set_suppress_ack_for_tid,
};
use super::unix_threads_sys::{current_tid, sleep_micros};
use super::unix_threads_tests::{
    block_all_rt_signals, unblock_sigset, PipeWorkerGuard, StopJoinGuard,
};
use crate::memory::{write_code, TrampolinePage};
use crate::HookError;

fn run_in_child(env_key: &str, test_name: &str) {
    let exe = std::env::current_exe().expect("current_exe");
    let output = Command::new(exe)
        .env(env_key, "1")
        .args(["--exact", test_name, "--test-threads=1", "--nocapture"])
        .output()
        .expect("spawn child test process");
    assert!(
        output.status.success(),
        "child process for {test_name} failed ({:?}):\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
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

fn delay_after_claim_5ms() {
    sleep_micros(5_000);
}

#[test]
fn pc_published_before_slot_parked_under_handler_delay() {
    let _serial = super::tests::test_lock();
    struct ClaimHookGuard;
    impl Drop for ClaimHookGuard {
        fn drop(&mut self) {
            set_after_claim_hook(None);
        }
    }

    let page = TrampolinePage::from_code(&SPIN_LOOP_CODE).expect("alloc spin page");
    let addr = page.as_ptr() as usize;
    let _spinner = SpinGuard::spawn(addr);

    set_after_claim_hook(Some(delay_after_claim_5ms));
    let _hook_guard = ClaimHookGuard;

    for i in 0..3 {
        // SAFETY: `addr` points to our mapped executable page with a live spinning worker.
        let res = unsafe { write_code(addr, &SAFE_RET_PATCH) };
        assert!(
            matches!(res, Err(HookError::Busy { addr: a }) if a == addr),
            "iter {i}: patcher read unpublished pc==0 and overwrote spinning worker: {res:?}"
        );
        // SAFETY: `addr` stays mapped while `page` is alive.
        let live = unsafe { std::slice::from_raw_parts(addr as *const u8, SPIN_LOOP_CODE.len()) };
        assert_eq!(live, &SPIN_LOOP_CODE, "iter {i}: target bytes were torn");
    }
}

#[test]
fn clobbered_signal_handler_is_detected_and_not_sent() {
    if std::env::var_os("PHENCORD_CLOBBER_SIG_CHILD").is_none() {
        let _serial = super::tests::test_lock();
        run_in_child(
            "PHENCORD_CLOBBER_SIG_CHILD",
            "memory::unix_threads_edge_tests::clobbered_signal_handler_is_detected_and_not_sent",
        );
        return;
    }

    let _patch = super::unix::lock_patch();
    let stop = Arc::new(AtomicBool::new(false));
    let ready = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let ready_c = Arc::clone(&ready);
    let worker = thread::spawn(move || {
        ready_c.store(true, Ordering::Release);
        while !stop_c.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(1));
        }
    });
    let _worker_guard = StopJoinGuard::new(Arc::clone(&stop), vec![worker]);
    assert!(wait_until(Duration::from_secs(2), || {
        ready.load(Ordering::Acquire)
    }));

    let parked1 = ParkedThreads::suspend_others(0x1000, 16).expect("initial park");
    drop(parked1);
    let sig1 = active_park_signal();
    assert!(sig1 > 0, "expected active park signal, got {sig1}");

    // Reset the cached signal to SIG_DFL externally; next park must NOT send `sig1`.
    // SAFETY: Running in a dedicated child process; simulates an external handler clobber.
    unsafe {
        let mut dfl: libc::sigaction = std::mem::zeroed();
        dfl.sa_sigaction = libc::SIG_DFL;
        libc::sigemptyset(&mut dfl.sa_mask);
        assert_eq!(libc::sigaction(sig1, &dfl, std::ptr::null_mut()), 0);
    }

    let parked2 = ParkedThreads::suspend_others(0x1000, 16).expect("reselected park");
    let stats2 = parked2.stats();
    drop(parked2);

    let sig2 = active_park_signal();
    assert!(
        sig2 > 0 && sig2 != sig1,
        "expected switch from clobbered signal {sig1}, got {sig2}"
    );
    assert!(stats2.parked >= 1, "expected parked >= 1, got {stats2:?}");
}

#[test]
fn emfile_proc_open_failure_fails_closed() {
    if std::env::var_os("PHENCORD_EMFILE_CHILD").is_none() {
        let _serial = super::tests::test_lock();
        run_in_child(
            "PHENCORD_EMFILE_CHILD",
            "memory::unix_threads_edge_tests::emfile_proc_open_failure_fails_closed",
        );
        return;
    }

    let _patch = super::unix::lock_patch();
    struct NofileGuard(libc::rlimit);
    impl Drop for NofileGuard {
        fn drop(&mut self) {
            // SAFETY: Restoring previously queried valid `RLIMIT_NOFILE`.
            unsafe {
                libc::setrlimit(libc::RLIMIT_NOFILE, &self.0);
            }
        }
    }

    // SAFETY: Querying and lowering soft `RLIMIT_NOFILE` inside an isolated child process.
    let orig = unsafe {
        let mut rlim: libc::rlimit = std::mem::zeroed();
        assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut rlim), 0);
        rlim
    };
    let guard = NofileGuard(orig);
    let low = libc::rlimit {
        rlim_cur: 0,
        rlim_max: orig.rlim_max,
    };
    // SAFETY: `rlim_cur = 0 <= rlim_max` forces `open("/proc/self/task")` to fail with `EMFILE`.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &low) }, 0);

    let res = ParkedThreads::suspend_others(0x1000, 16);
    drop(guard);

    assert!(
        matches!(res, Err(HookError::Busy { addr: 0x1000 })),
        "EMFILE opening /proc/self/task must fail closed, got {res:?}"
    );
}

#[test]
fn deliverable_non_responder_fails_closed() {
    let _serial = super::tests::test_lock();
    struct SuppressGuard;
    impl Drop for SuppressGuard {
        fn drop(&mut self) {
            set_suppress_ack_for_tid(0);
        }
    }

    let page = TrampolinePage::from_code(&SPIN_LOOP_CODE).expect("alloc page");
    let addr = page.as_ptr() as usize;

    let stop = Arc::new(AtomicBool::new(false));
    let tid_slot = Arc::new(AtomicI32::new(0));
    let stop_c = Arc::clone(&stop);
    let tid_c = Arc::clone(&tid_slot);
    let worker = thread::spawn(move || {
        tid_c.store(current_tid(), Ordering::Release);
        while !stop_c.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(1));
        }
    });
    let _worker_guard = StopJoinGuard::new(Arc::clone(&stop), vec![worker]);
    assert!(wait_until(Duration::from_secs(2), || {
        tid_slot.load(Ordering::Acquire) > 0
    }));
    let worker_tid = tid_slot.load(Ordering::Acquire);

    set_suppress_ack_for_tid(worker_tid);
    let _suppress_guard = SuppressGuard;

    // SAFETY: `addr` points to a mapped executable page.
    let res = unsafe { write_code(addr, &SAFE_RET_PATCH) };
    drop(_suppress_guard);
    drop(_worker_guard);

    assert!(
        matches!(res, Err(HookError::Busy { addr: a }) if a == addr),
        "deliverable sibling that misses ACK deadline must fail closed, got {res:?}"
    );
    // SAFETY: `addr` stays mapped while `page` is alive.
    let live = unsafe { std::slice::from_raw_parts(addr as *const u8, SPIN_LOOP_CODE.len()) };
    assert_eq!(live, &SPIN_LOOP_CODE, "target bytes modified on non-ACK");
}

#[test]
fn blocked_signal_syscall_pc_inside_range_fails_closed() {
    let _serial = super::tests::test_lock();
    let _patch = super::unix::lock_patch();

    let mut fds = [-1i32; 2];
    // SAFETY: `fds` is a valid 2-element array for `pipe`.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let (rfd, wfd) = (fds[0], fds[1]);

    let tid_slot = Arc::new(AtomicI32::new(0));
    let tid_c = Arc::clone(&tid_slot);
    let worker = thread::spawn(move || {
        let set = block_all_rt_signals();
        tid_c.store(current_tid(), Ordering::Release);
        let mut byte = 0u8;
        // SAFETY: `rfd` is a valid pipe read fd and `byte` is a writable stack buffer.
        let _ = unsafe { libc::read(rfd, (&mut byte as *mut u8).cast::<c_void>(), 1) };
        unblock_sigset(&set);
    });
    let _pipe_guard = PipeWorkerGuard::new(rfd, wfd, worker);
    assert!(wait_until(Duration::from_secs(2), || {
        tid_slot.load(Ordering::Acquire) > 0
    }));
    let worker_tid = tid_slot.load(Ordering::Acquire);

    // Ensure park signal is installed so we query `classify_non_responder` with the active signal.
    let warmup = ParkedThreads::suspend_others(0x1000, 16).expect("warmup park");
    drop(warmup);
    let sig = active_park_signal();
    // SAFETY: `getpid` has no preconditions.
    let pid = unsafe { libc::getpid() };

    let mut blocked_pc = 0usize;
    assert!(
        wait_until(Duration::from_secs(2), || {
            if let NonResponderState::BlockedInSyscall { pc } =
                classify_non_responder(pid, worker_tid, sig)
            {
                if pc != 0 {
                    blocked_pc = pc;
                    return true;
                }
            }
            false
        }),
        "blocked worker never reported a non-zero syscall PC"
    );

    let target = blocked_pc & !3usize;
    let res = ParkedThreads::suspend_others(target, 16).map(drop);
    drop(_pipe_guard);

    assert!(
        matches!(res, Err(HookError::Busy { addr: a }) if a == target),
        "BlockedInSyscall sibling whose PC lies inside patch range must fail closed, got {res:?}"
    );
}

static PASS2_TARGET: AtomicUsize = AtomicUsize::new(0);
static PASS2_FIRED: AtomicBool = AtomicBool::new(false);
static PASS2_SPINNER: Mutex<Option<SpinGuard>> = Mutex::new(None);

fn spawn_spinner_after_pass1() {
    if !PASS2_FIRED.swap(true, Ordering::AcqRel) {
        let addr = PASS2_TARGET.load(Ordering::Acquire);
        *PASS2_SPINNER.lock().unwrap_or_else(|e| e.into_inner()) = Some(SpinGuard::spawn(addr));
    }
}

#[test]
fn second_convergence_pass_catches_thread_spawned_mid_park() {
    let _serial = super::tests::test_lock();
    struct Pass2Guard;
    impl Drop for Pass2Guard {
        fn drop(&mut self) {
            set_after_pass1_hook(None);
            let _ = PASS2_SPINNER
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
        }
    }

    let page = TrampolinePage::from_code(&SPIN_LOOP_CODE).expect("alloc spin page");
    let addr = page.as_ptr() as usize;

    let sleeper_stop = Arc::new(AtomicBool::new(false));
    let sleeper_ready = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&sleeper_stop);
    let ready_c = Arc::clone(&sleeper_ready);
    let sleeper = thread::spawn(move || {
        ready_c.store(true, Ordering::Release);
        while !stop_c.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(50));
        }
    });
    let _sleeper_guard = StopJoinGuard::new(Arc::clone(&sleeper_stop), vec![sleeper]);
    assert!(wait_until(Duration::from_secs(2), || {
        sleeper_ready.load(Ordering::Acquire)
    }));
    thread::sleep(Duration::from_millis(5));

    PASS2_TARGET.store(addr, Ordering::Release);
    PASS2_FIRED.store(false, Ordering::Release);
    set_after_pass1_hook(Some(spawn_spinner_after_pass1));
    let _pass2_guard = Pass2Guard;

    // SAFETY: `addr` points to our mapped executable page; pass 1 must catch the newly spawned spinner.
    let res = unsafe { write_code(addr, &SAFE_RET_PATCH) };
    drop(_pass2_guard);
    drop(_sleeper_guard);

    assert!(
        PASS2_FIRED.load(Ordering::Acquire),
        "after-pass1 hook did not run"
    );
    assert!(
        matches!(res, Err(HookError::Busy { addr: a }) if a == addr),
        "second convergence pass must catch sibling spawned after pass 0, got {res:?}"
    );
    // SAFETY: `addr` stays mapped while `page` is alive.
    let live = unsafe { std::slice::from_raw_parts(addr as *const u8, SPIN_LOOP_CODE.len()) };
    assert_eq!(
        live, &SPIN_LOOP_CODE,
        "target bytes overwritten despite mid-park thread spawn"
    );
}

#[test]
fn proc_status_and_syscall_parsers_cover_blocked_states() {
    let status = b"Name:\tpulse-mainloop\nState:\tS (sleeping)\nSigBlk:\tfffffffe7ffbfeff\nSigIgn:\t0000000000001000\n";
    let (comm, blk, ign) = parse_status_masks(status).expect("parse status");
    assert_eq!(comm.as_str(), "pulse-mainloop");
    assert_eq!(blk, 0xfffffffe_7ffbfeff);
    assert_eq!(ign, 0x1000);

    assert_eq!(
        parse_syscall_state(b"running\n", comm),
        NonResponderState::BlockedRunning
    );
    assert_eq!(
        parse_syscall_state(
            b"63 0x3 0xffffac61a0c0 0x1 0x0 0x0 0x0 0xffffac562500 0x7f0012345678\n",
            comm
        ),
        NonResponderState::BlockedInSyscall {
            pc: 0x7f00_1234_5678
        }
    );
    assert_eq!(
        parse_syscall_state(b"-1 0x7fff12340000 0x7f00abcdef00\n", comm),
        NonResponderState::BlockedInSyscall {
            pc: 0x7f00_abcd_ef00
        }
    );
    let mut expected_comm = ThreadComm::default();
    expected_comm.bytes[..14].copy_from_slice(b"pulse-mainloop");
    expected_comm.len = 14;
    assert_eq!(
        parse_syscall_state(b"-1 0x0 0x0\n", comm),
        NonResponderState::BlockedUnknown {
            comm: expected_comm
        }
    );
    assert_eq!(
        parse_syscall_state(b"-1\n", comm),
        NonResponderState::BlockedUnknown {
            comm: expected_comm
        }
    );
}
