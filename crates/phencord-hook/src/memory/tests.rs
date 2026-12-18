pub(crate) use super::test_lock;

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub(super) mod retry_tests {
    use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::test_lock;
    use crate::memory::{write_code, TrampolinePage};
    use crate::HookError;

    #[cfg(all(target_arch = "x86_64", windows))]
    pub(in super::super) const SPIN_LOOP_CODE: [u8; 16] = [
        0xc6, 0x02, 0x01, 0x80, 0x39, 0x00, 0x75, 0x04, 0xf3, 0x90, 0xeb, 0xf7, 0xc3, 0x90, 0x90,
        0x90,
    ];

    #[cfg(all(target_arch = "x86_64", unix))]
    pub(in super::super) const SPIN_LOOP_CODE: [u8; 16] = [
        0xc6, 0x06, 0x01, 0x80, 0x3f, 0x00, 0x75, 0x04, 0xf3, 0x90, 0xeb, 0xf7, 0xc3, 0x90, 0x90,
        0x90,
    ];

    #[cfg(target_arch = "x86_64")]
    pub(in super::super) const SAFE_RET_PATCH: [u8; 16] = [0xc3; 16];

    #[cfg(target_arch = "aarch64")]
    pub(in super::super) const SPIN_LOOP_CODE: [u8; 16] = [
        0x22, 0xfc, 0x9f, 0x08, // +0:  stlrb w2, [x1]   (entered = 1; w2 = 1 passed as arg 2)
        0x02, 0xfc, 0xdf, 0x08, // +4:  ldarb w2, [x0]   (load stop)
        0xe2, 0xff, 0xff, 0x34, // +8:  cbz   w2, -4     (spin strictly inside [0, 16))
        0xc0, 0x03, 0x5f, 0xd6, // +12: ret
    ];

    #[cfg(target_arch = "aarch64")]
    pub(in super::super) const SAFE_RET_PATCH: [u8; 16] = [
        0xc0, 0x03, 0x5f, 0xd6, 0xc0, 0x03, 0x5f, 0xd6, 0xc0, 0x03, 0x5f, 0xd6, 0xc0, 0x03, 0x5f,
        0xd6,
    ];

    fn current_conflicts_seen() -> u64 {
        #[cfg(target_os = "windows")]
        {
            crate::memory::windows_threads::conflicts_seen()
        }
        #[cfg(target_os = "linux")]
        {
            crate::memory::unix_threads::conflicts_seen()
        }
    }

    fn current_last_attempts() -> u32 {
        #[cfg(target_os = "windows")]
        {
            crate::memory::windows_threads::last_park_attempts()
        }
        #[cfg(target_os = "linux")]
        {
            crate::memory::unix_threads::last_park_attempts()
        }
    }

    fn set_mid_write_probe(hook: Option<fn()>) {
        #[cfg(target_os = "windows")]
        crate::memory::windows::set_mid_write_probe(hook);
        #[cfg(target_os = "linux")]
        crate::memory::unix::set_mid_write_probe(hook);
    }

    fn set_on_conflict_hook(hook: Option<fn()>) {
        #[cfg(target_os = "windows")]
        crate::memory::windows_threads::set_on_conflict_hook(hook);
        #[cfg(target_os = "linux")]
        crate::memory::unix_threads::set_on_conflict_hook(hook);
    }

    pub(in super::super) fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            thread::sleep(Duration::from_millis(1));
        }
        pred()
    }

    pub(in super::super) fn spawn_spin_worker(
        code_addr: usize,
    ) -> (Arc<AtomicBool>, Arc<AtomicBool>, thread::JoinHandle<()>) {
        let stop = Arc::new(AtomicBool::new(false));
        let entered = Arc::new(AtomicBool::new(false));
        let exited = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let entered_c = Arc::clone(&entered);
        let exited_c = Arc::clone(&exited);

        let handle = thread::spawn(move || {
            #[cfg(target_arch = "aarch64")]
            {
                // SAFETY: `code_addr` points to 16-byte `SPIN_LOOP_CODE` taking `(stop, entered, 1u32)`.
                let spin_fn: extern "C" fn(*const AtomicBool, *const AtomicBool, u32) =
                    unsafe { std::mem::transmute(code_addr) };
                spin_fn(Arc::as_ptr(&stop_c), Arc::as_ptr(&entered_c), 1);
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                // SAFETY: `code_addr` points to `SPIN_LOOP_CODE` on an executable `TrampolinePage`.
                let spin_fn: extern "C" fn(*const AtomicBool, *const AtomicBool) =
                    unsafe { std::mem::transmute(code_addr) };
                spin_fn(Arc::as_ptr(&stop_c), Arc::as_ptr(&entered_c));
            }
            exited_c.store(true, Ordering::Release);
        });
        assert!(
            wait_until(Duration::from_secs(2), || entered.load(Ordering::Acquire)),
            "spin worker never entered executable page"
        );
        (stop, exited, handle)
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

        fn stop_and_assert_exit(mut self) {
            self.stop.store(true, Ordering::Release);
            let exited = wait_until(Duration::from_secs(2), || {
                self.exited.load(Ordering::Acquire)
            });
            if let Some(h) = self.handle.take() {
                h.join().expect("join spin worker");
            }
            assert!(exited, "spin worker stayed stuck after stop flag");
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

    #[test]
    fn write_code_retry_bound_holds_on_persistent_conflict() {
        let _serial = test_lock();
        let page = TrampolinePage::from_code(&SPIN_LOOP_CODE).expect("alloc spin page");
        let addr = page.as_ptr() as usize;
        let spinner = SpinGuard::spawn(addr);

        let t0 = Instant::now();
        // SAFETY: `addr` points to a mapped executable page.
        let res = unsafe { write_code(addr, &SAFE_RET_PATCH) };
        let elapsed = t0.elapsed();
        let attempts = current_last_attempts();

        spinner.stop_and_assert_exit();

        assert!(
            matches!(res, Err(HookError::Busy { addr: err_addr }) if err_addr == addr),
            "expected HookError::Busy, got {res:?}"
        );
        assert!(
            (1..=8).contains(&attempts) && (attempts == 8 || elapsed >= Duration::from_millis(250)),
            "expected bounded retry exhaustion (8 attempts or 250ms budget), got attempts={attempts} elapsed={elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "retry bound too slow: {elapsed:?}"
        );
    }

    static DET_STOP_PTR: AtomicPtr<AtomicBool> = AtomicPtr::new(std::ptr::null_mut());
    static DET_EXITED_PTR: AtomicPtr<AtomicBool> = AtomicPtr::new(std::ptr::null_mut());

    fn release_spinner_on_conflict() {
        let stop = DET_STOP_PTR.load(Ordering::Acquire);
        let exited = DET_EXITED_PTR.load(Ordering::Acquire);
        if !stop.is_null() && !exited.is_null() {
            // SAFETY: Both pointers stay valid until `handle.join()` after `write_code` returns.
            unsafe {
                (*stop).store(true, Ordering::Release);
                let _ = wait_until(Duration::from_secs(2), || (*exited).load(Ordering::Acquire));
            }
        }
    }

    #[test]
    fn write_code_retries_and_succeeds_when_thread_leaves_target() {
        let _serial = test_lock();
        struct HookGuard;
        impl Drop for HookGuard {
            fn drop(&mut self) {
                set_on_conflict_hook(None);
                DET_STOP_PTR.store(std::ptr::null_mut(), Ordering::Release);
                DET_EXITED_PTR.store(std::ptr::null_mut(), Ordering::Release);
            }
        }

        let page = TrampolinePage::from_code(&SPIN_LOOP_CODE).expect("alloc spin page");
        let addr = page.as_ptr() as usize;
        let spinner = SpinGuard::spawn(addr);
        let conflicts_before = current_conflicts_seen();

        DET_STOP_PTR.store(Arc::as_ptr(&spinner.stop).cast_mut(), Ordering::Release);
        DET_EXITED_PTR.store(Arc::as_ptr(&spinner.exited).cast_mut(), Ordering::Release);
        set_on_conflict_hook(Some(release_spinner_on_conflict));
        let _guard = HookGuard;

        // SAFETY: `addr` is a mapped executable page; conflict hook synchronously drains worker.
        let res = unsafe { write_code(addr, &SAFE_RET_PATCH) };
        let attempts = current_last_attempts();
        drop(_guard);

        spinner.stop_and_assert_exit();

        assert!(
            res.is_ok(),
            "expected deterministic retry to succeed, got {res:?}"
        );
        assert_eq!(
            current_conflicts_seen(),
            conflicts_before + 1,
            "expected exactly one PC conflict before deterministic drain and success"
        );
        assert!(
            attempts >= 2,
            "expected at least 2 attempts across retry, got {attempts}"
        );
    }

    static PROBE_COUNTERS: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
    static PROBE_CALLED: AtomicBool = AtomicBool::new(false);
    static PROBE_MOVED: AtomicBool = AtomicBool::new(false);

    /// Runs inside `write_code_locked` (between byte copy and protection restore): must do zero
    /// heap allocations and zero user-space locks while verifying all workers are frozen.
    fn mid_write_freeze_probe() {
        PROBE_CALLED.store(true, Ordering::Release);
        let before: [u64; 3] = std::array::from_fn(|i| PROBE_COUNTERS[i].load(Ordering::Relaxed));
        thread::sleep(Duration::from_millis(20));
        let after: [u64; 3] = std::array::from_fn(|i| PROBE_COUNTERS[i].load(Ordering::Relaxed));
        if before != after {
            PROBE_MOVED.store(true, Ordering::Release);
        }
    }

    #[test]
    fn write_code_keeps_sibling_threads_stopped_during_write() {
        let _serial = test_lock();
        struct ProbeGuard;
        impl Drop for ProbeGuard {
            fn drop(&mut self) {
                set_mid_write_probe(None);
            }
        }

        for c in &PROBE_COUNTERS {
            c.store(0, Ordering::Release);
        }
        PROBE_CALLED.store(false, Ordering::Release);
        PROBE_MOVED.store(false, Ordering::Release);

        struct WorkersGuard {
            stop: Arc<AtomicBool>,
            handles: Vec<thread::JoinHandle<()>>,
        }
        impl Drop for WorkersGuard {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Release);
                for w in self.handles.drain(..) {
                    let _ = w.join();
                }
            }
        }

        let stop = Arc::new(AtomicBool::new(false));
        let mut workers = Vec::with_capacity(3);
        for ctr in &PROBE_COUNTERS {
            let stop_c = Arc::clone(&stop);
            workers.push(thread::spawn(move || {
                while !stop_c.load(Ordering::Acquire) {
                    ctr.fetch_add(1, Ordering::Relaxed);
                    std::hint::spin_loop();
                }
            }));
        }
        let _workers_guard = WorkersGuard {
            stop: Arc::clone(&stop),
            handles: workers,
        };

        assert!(wait_until(Duration::from_secs(2), || {
            PROBE_COUNTERS.iter().all(|c| c.load(Ordering::Relaxed) > 0)
        }));

        let page = TrampolinePage::from_code(&SAFE_RET_PATCH).expect("alloc probe page");
        let addr = page.as_ptr() as usize;
        set_mid_write_probe(Some(mid_write_freeze_probe));
        let _guard = ProbeGuard;

        // SAFETY: `addr` is a mapped executable page; probe verifies workers stay stopped mid-write.
        let res = unsafe { write_code(addr, &SAFE_RET_PATCH) };
        drop(_guard);
        drop(_workers_guard);

        assert!(res.is_ok(), "write_code failed: {res:?}");
        assert!(
            PROBE_CALLED.load(Ordering::Acquire),
            "mid-write probe was never invoked"
        );
        assert!(
            !PROBE_MOVED.load(Ordering::Acquire),
            "sibling threads kept executing during write_code_locked"
        );
    }
}
