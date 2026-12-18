use std::ffi::c_void;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::tests::retry_tests::{
    spawn_spin_worker, wait_until, SAFE_RET_PATCH, SPIN_LOOP_CODE,
};
use super::windows_threads::{last_park_attempts, set_after_pass1_hook, ParkedThreads};
use super::windows_threads_sys::{am_i_last_thread, set_force_ctx_fail};
use crate::memory::{write_code, TrampolinePage};
use crate::HookError;

struct StopJoinGuard {
    stop: Arc<AtomicBool>,
    handles: Vec<thread::JoinHandle<()>>,
}

impl StopJoinGuard {
    fn new(stop: Arc<AtomicBool>, handles: Vec<thread::JoinHandle<()>>) -> Self {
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

#[link(name = "kernel32")]
extern "system" {
    fn GetProcessHeap() -> *mut c_void;
    fn HeapLock(h_heap: *mut c_void) -> i32;
    fn HeapUnlock(h_heap: *mut c_void) -> i32;
}

#[test]
fn windows_park_freezes_workers_until_drop() {
    let _serial = super::tests::test_lock();
    let _patch = super::windows::lock_patch();
    let stop = Arc::new(AtomicBool::new(false));
    let counters: [Arc<AtomicU64>; 3] = std::array::from_fn(|_| Arc::new(AtomicU64::new(0)));
    let mut workers = Vec::with_capacity(3);
    for ctr in &counters {
        let stop_c = Arc::clone(&stop);
        let ctr_c = Arc::clone(ctr);
        workers.push(thread::spawn(move || {
            while !stop_c.load(Ordering::Acquire) {
                ctr_c.fetch_add(1, Ordering::Relaxed);
                thread::yield_now();
            }
        }));
    }
    let _workers_guard = StopJoinGuard::new(Arc::clone(&stop), workers);

    assert!(wait_until(Duration::from_secs(2), || {
        counters.iter().all(|c| c.load(Ordering::Relaxed) > 0)
    }));

    // Stack-only snapshots inside the parked window: zero heap allocations, zero asserts until drop.
    let parked = ParkedThreads::suspend_others(0x1000, 16).expect("suspend_others");
    let stats = parked.stats();
    let frozen: [u64; 3] = std::array::from_fn(|i| counters[i].load(Ordering::Relaxed));
    thread::sleep(Duration::from_millis(15));
    let still_frozen: [u64; 3] = std::array::from_fn(|i| counters[i].load(Ordering::Relaxed));
    drop(parked);

    assert!(
        stats.parked >= 3,
        "expected >= 3 parked workers, got {stats:?}"
    );
    assert_eq!(frozen, still_frozen, "workers kept running while parked");

    assert!(
        wait_until(Duration::from_secs(2), || {
            counters
                .iter()
                .zip(still_frozen)
                .all(|(c, prev)| c.load(Ordering::Relaxed) > prev)
        }),
        "workers did not resume after ParkedThreads dropped"
    );
}

#[test]
fn windows_park_handles_short_lived_exiting_threads() {
    let _serial = super::tests::test_lock();
    let _patch = super::windows::lock_patch();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let churn = thread::spawn(move || {
        while !stop_c.load(Ordering::Acquire) {
            let t = thread::spawn(|| {
                std::hint::black_box(42u32);
            });
            let _ = t.join();
        }
    });

    let _churn_guard = StopJoinGuard::new(Arc::clone(&stop), vec![churn]);

    for _ in 0..20 {
        let parked = ParkedThreads::suspend_others(0x1000, 16).expect("suspend_others");
        drop(parked);
    }
}

#[test]
fn windows_failed_get_thread_context_retries_and_fails_closed() {
    let _serial = super::tests::test_lock();

    struct CtxFailGuard;
    impl Drop for CtxFailGuard {
        fn drop(&mut self) {
            set_force_ctx_fail(false);
        }
    }

    let page = TrampolinePage::from_code(&SPIN_LOOP_CODE).expect("alloc page");
    let addr = page.as_ptr() as usize;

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

    set_force_ctx_fail(true);
    let _guard = CtxFailGuard;
    let started = Instant::now();
    // SAFETY: `addr` points to a mapped executable page.
    let res = unsafe { write_code(addr, &SAFE_RET_PATCH) };
    let elapsed = started.elapsed();
    let attempts = last_park_attempts();
    drop(_guard);
    drop(_worker_guard);

    assert!(
        matches!(res, Err(HookError::Busy { addr: a }) if a == addr),
        "failed GetThreadContext must retry and fail closed with Busy, got {res:?}"
    );
    assert!(
        (1..=8).contains(&attempts) && (attempts == 8 || elapsed >= Duration::from_millis(250)),
        "expected full 8 attempts or 250ms budget exhaustion on ctx failure, got attempts={attempts} elapsed={elapsed:?}"
    );
    // SAFETY: `addr` is still mapped; bytes must remain untouched on fail-closed.
    let current = unsafe { std::slice::from_raw_parts(addr as *const u8, SPIN_LOOP_CODE.len()) };
    assert_eq!(current, &SPIN_LOOP_CODE, "bytes modified despite ctx fail");
}

#[test]
fn windows_am_i_last_thread_returns_false_with_sibling() {
    let _serial = super::tests::test_lock();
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

    assert!(
        !am_i_last_thread(),
        "ThreadAmILastThread must return false while a sibling thread is alive"
    );
}

#[test]
fn windows_no_heap_alloc_while_parked_under_heap_lock() {
    if std::env::var_os("PHENCORD_HEAPLOCK_CHILD").is_some() {
        let page = TrampolinePage::from_code(&SPIN_LOOP_CODE).expect("alloc page");
        let addr = page.as_ptr() as usize;

        let stop = Arc::new(AtomicBool::new(false));
        let held = Arc::new(AtomicBool::new(false));
        let locks = Arc::new(AtomicU64::new(0));
        let stop_c = Arc::clone(&stop);
        let held_c = Arc::clone(&held);
        let locks_c = Arc::clone(&locks);
        let worker = thread::spawn(move || {
            // SAFETY: `GetProcessHeap` returns the default process heap valid for process life.
            let heap = unsafe { GetProcessHeap() };
            while !stop_c.load(Ordering::Acquire) {
                // SAFETY: Balanced `HeapLock`/`HeapUnlock` on the default process heap.
                unsafe {
                    if HeapLock(heap) != 0 {
                        held_c.store(true, Ordering::Release);
                        locks_c.fetch_add(1, Ordering::Relaxed);
                        let until = Instant::now() + Duration::from_micros(500);
                        while Instant::now() < until && !stop_c.load(Ordering::Acquire) {
                            std::hint::spin_loop();
                        }
                        held_c.store(false, Ordering::Release);
                        HeapUnlock(heap);
                    }
                }
                thread::yield_now();
            }
        });
        let _worker_guard = StopJoinGuard::new(Arc::clone(&stop), vec![worker]);

        assert!(wait_until(Duration::from_secs(2), || {
            locks.load(Ordering::Relaxed) >= 3
        }));
        // Warm `PARK_BUF` once with a live sibling so it is already sized before the timed loop.
        // SAFETY: `addr` is a mapped executable page.
        unsafe { write_code(addr, &SPIN_LOOP_CODE) }.expect("warm write_code");

        for _ in 0..25 {
            assert!(
                wait_until(Duration::from_secs(2), || held.load(Ordering::Acquire)),
                "heap-lock worker stopped acquiring HeapLock"
            );
            // SAFETY: `addr` is a mapped executable page; zero Win32 heap allocs allowed inside park.
            unsafe { write_code(addr, &SPIN_LOOP_CODE) }.expect("write_code under HeapLock");
        }
        return;
    }

    let _serial = super::tests::test_lock();
    let exe = std::env::current_exe().expect("current_exe");
    let mut child = Command::new(exe)
        .env("PHENCORD_HEAPLOCK_CHILD", "1")
        .args([
            "--exact",
            "memory::windows_threads_tests::windows_no_heap_alloc_while_parked_under_heap_lock",
            "--test-threads=1",
        ])
        .spawn()
        .expect("spawn heaplock child");

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(st) = child.try_wait().expect("try_wait") {
            break Some(st);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(20));
    };
    let st = status.expect("child deadlocked on HeapLock while threads were parked");
    assert!(st.success(), "heaplock child failed with {st:?}");
}

#[test]
fn windows_spawning_threads_converge_during_park() {
    let _serial = super::tests::test_lock();
    let page = TrampolinePage::from_code(&SAFE_RET_PATCH).expect("alloc page");
    let addr = page.as_ptr() as usize;

    let stop = Arc::new(AtomicBool::new(false));
    let spawned = Arc::new(AtomicU64::new(0));
    let stop_c = Arc::clone(&stop);
    let spawned_c = Arc::clone(&spawned);
    let spawner = thread::spawn(move || {
        while !stop_c.load(Ordering::Acquire) {
            let t = thread::spawn(|| std::hint::black_box(99u32));
            let _ = t.join();
            spawned_c.fetch_add(1, Ordering::Relaxed);
            thread::sleep(Duration::from_millis(1));
        }
    });
    let _spawner_guard = StopJoinGuard::new(Arc::clone(&stop), vec![spawner]);

    assert!(wait_until(Duration::from_secs(2), || {
        spawned.load(Ordering::Relaxed) >= 2
    }));

    for _ in 0..10 {
        // SAFETY: `addr` is a mapped executable page.
        unsafe { write_code(addr, &SAFE_RET_PATCH) }.expect("converge during spawns");
    }
}

type SpinnerState = (Arc<AtomicBool>, Arc<AtomicBool>, thread::JoinHandle<()>);
static PASS2_TARGET: AtomicUsize = AtomicUsize::new(0);
static PASS2_FIRED: AtomicBool = AtomicBool::new(false);
static PASS2_SPINNER: Mutex<Option<SpinnerState>> = Mutex::new(None);

fn spawn_spinner_after_pass1() {
    if !PASS2_FIRED.swap(true, Ordering::AcqRel) {
        let addr = PASS2_TARGET.load(Ordering::Acquire);
        let state = spawn_spin_worker(addr);
        *PASS2_SPINNER.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);
    }
}

#[test]
fn windows_second_convergence_pass_catches_thread_spawned_mid_park() {
    let _serial = super::tests::test_lock();
    struct Pass2Guard;
    impl Drop for Pass2Guard {
        fn drop(&mut self) {
            set_after_pass1_hook(None);
            if let Some((stop, exited, h)) = PASS2_SPINNER
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                stop.store(true, Ordering::Release);
                let _ = wait_until(Duration::from_secs(2), || exited.load(Ordering::Acquire));
                let _ = h.join();
            }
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
    assert!(
        PASS2_FIRED.load(Ordering::Acquire),
        "after-pass1 hook did not run"
    );
    assert!(
        matches!(res, Err(HookError::Busy { addr: a }) if a == addr),
        "second convergence pass must catch sibling spawned after pass 0, got {res:?}"
    );
    // SAFETY: `addr` remains mapped while `page` is alive.
    let current = unsafe { std::slice::from_raw_parts(addr as *const u8, SPIN_LOOP_CODE.len()) };
    assert_eq!(current, &SPIN_LOOP_CODE, "target bytes overwritten despite mid-park spawn");
}
