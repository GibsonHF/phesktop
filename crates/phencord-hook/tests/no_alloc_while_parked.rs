//! Proves that warm `write_code` calls perform zero heap allocations or deallocations while
//! parking sibling threads and patching code (catches any allocation inside the parked window).

#[cfg(any(target_os = "windows", target_os = "linux"))]
mod no_alloc_test {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    use phencord_hook::memory::{write_code, TrampolinePage};

    #[cfg(target_os = "windows")]
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    #[inline]
    fn current_os_tid() -> u32 {
        #[cfg(target_os = "windows")]
        // SAFETY: `GetCurrentThreadId` has no preconditions and allocates nothing.
        unsafe {
            GetCurrentThreadId()
        }
        #[cfg(target_os = "linux")]
        // SAFETY: `SYS_gettid` is a raw read-only syscall taking no pointers or locks.
        unsafe {
            libc::syscall(libc::SYS_gettid) as u32
        }
    }

    struct CountingAlloc;

    static MEASURING_TID: AtomicU32 = AtomicU32::new(0);
    static ALLOCS: AtomicU64 = AtomicU64::new(0);
    static DEALLOCS: AtomicU64 = AtomicU64::new(0);

    #[global_allocator]
    static GLOBAL: CountingAlloc = CountingAlloc;

    // SAFETY: Delegates all allocations directly to `System` while counting calls on `MEASURING_TID`.
    unsafe impl GlobalAlloc for CountingAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let tid = MEASURING_TID.load(Ordering::Relaxed);
            if tid != 0 && current_os_tid() == tid {
                ALLOCS.fetch_add(1, Ordering::Relaxed);
            }
            // SAFETY: Forwarding to `System::alloc` with the exact same `layout`.
            unsafe { System.alloc(layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let tid = MEASURING_TID.load(Ordering::Relaxed);
            if tid != 0 && current_os_tid() == tid {
                ALLOCS.fetch_add(1, Ordering::Relaxed);
            }
            // SAFETY: Forwarding to `System::alloc_zeroed` with the exact same `layout`.
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            let tid = MEASURING_TID.load(Ordering::Relaxed);
            if tid != 0 && current_os_tid() == tid {
                DEALLOCS.fetch_add(1, Ordering::Relaxed);
            }
            // SAFETY: Forwarding to `System::dealloc` with the exact same `ptr` and `layout`.
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let tid = MEASURING_TID.load(Ordering::Relaxed);
            if tid != 0 && current_os_tid() == tid {
                ALLOCS.fetch_add(1, Ordering::Relaxed);
            }
            // SAFETY: Forwarding to `System::realloc` with the exact same arguments.
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    #[cfg(target_arch = "x86_64")]
    const PATCH_A: [u8; 16] = [0xc3; 16];
    #[cfg(target_arch = "x86_64")]
    const PATCH_B: [u8; 16] = [
        0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0xc3, 0xc3, 0xc3, 0xc3, 0xc3, 0xc3, 0xc3,
        0xc3,
    ];

    #[cfg(target_arch = "aarch64")]
    const PATCH_A: [u8; 16] = [
        0xc0, 0x03, 0x5f, 0xd6, 0xc0, 0x03, 0x5f, 0xd6, 0xc0, 0x03, 0x5f, 0xd6, 0xc0, 0x03, 0x5f,
        0xd6,
    ];
    #[cfg(target_arch = "aarch64")]
    const PATCH_B: [u8; 16] = [
        0x1f, 0x20, 0x03, 0xd5, 0x1f, 0x20, 0x03, 0xd5, 0xc0, 0x03, 0x5f, 0xd6, 0xc0, 0x03, 0x5f,
        0xd6,
    ];

    #[test]
    fn warm_write_code_performs_zero_heap_allocations_with_active_workers() {
        let page = TrampolinePage::from_code(&PATCH_A).expect("alloc target page");
        let addr = page.as_ptr() as usize;

        let stop = Arc::new(AtomicBool::new(false));
        let ticks = Arc::new(AtomicU64::new(0));
        let mut workers = Vec::with_capacity(4);
        for _ in 0..4 {
            let stop_c = Arc::clone(&stop);
            let ticks_c = Arc::clone(&ticks);
            workers.push(thread::spawn(move || {
                while !stop_c.load(Ordering::Acquire) {
                    ticks_c.fetch_add(1, Ordering::Relaxed);
                    thread::yield_now();
                }
            }));
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && ticks.load(Ordering::Relaxed) < 10 {
            thread::sleep(Duration::from_millis(1));
        }

        // One warm-up call initializes static slot buffers / signal handler / ntdll pointers.
        // SAFETY: `addr` points to our mapped executable page.
        unsafe { write_code(addr, &PATCH_B) }.expect("warm write_code");

        let my_tid = current_os_tid();
        ALLOCS.store(0, Ordering::SeqCst);
        DEALLOCS.store(0, Ordering::SeqCst);
        MEASURING_TID.store(my_tid, Ordering::SeqCst);

        let mut results = [true; 10];
        for (idx, slot) in results.iter_mut().enumerate() {
            let bytes = if idx % 2 == 0 { &PATCH_A } else { &PATCH_B };
            // SAFETY: `addr` points to our mapped executable page.
            *slot = unsafe { write_code(addr, bytes) }.is_ok();
        }

        MEASURING_TID.store(0, Ordering::SeqCst);
        let allocs = ALLOCS.load(Ordering::SeqCst);
        let deallocs = DEALLOCS.load(Ordering::SeqCst);

        stop.store(true, Ordering::Release);
        for w in workers {
            w.join().expect("join worker");
        }

        assert!(results.iter().all(|&ok| ok), "one or more writes failed: {results:?}");
        assert_eq!(
            allocs, 0,
            "write_code performed {allocs} heap allocations while parking/patching"
        );
        assert_eq!(
            deallocs, 0,
            "write_code performed {deallocs} heap deallocations while parking/patching"
        );
    }
}
