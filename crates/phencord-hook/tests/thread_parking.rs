use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use phencord_hook::memory::{page_size, write_code, TrampolinePage};
use phencord_hook::{HookError, InlineHook};

static TEST_SERIAL: Mutex<()> = Mutex::new(());

fn test_lock() -> MutexGuard<'static, ()> {
    TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(all(target_arch = "x86_64", windows))]
const SPIN_LOOP_CODE: [u8; 16] = [
    0xc6, 0x02, 0x01, // mov byte ptr [rdx], 1
    0x80, 0x39, 0x00, // cmp byte ptr [rcx], 0
    0x75, 0x04, // jne +4 -> ret
    0xf3, 0x90, // pause
    0xeb, 0xf7, // jmp -9 -> cmp
    0xc3, // ret
    0x90, 0x90, 0x90,
];

#[cfg(all(target_arch = "x86_64", unix))]
const SPIN_LOOP_CODE: [u8; 16] = [
    0xc6, 0x06, 0x01, // mov byte ptr [rsi], 1
    0x80, 0x3f, 0x00, // cmp byte ptr [rdi], 0
    0x75, 0x04, // jne +4 -> ret
    0xf3, 0x90, // pause
    0xeb, 0xf7, // jmp -9 -> cmp
    0xc3, // ret
    0x90, 0x90, 0x90,
];

#[cfg(target_arch = "x86_64")]
const SAFE_RET_PATCH: [u8; 16] = [0xc3; 16];

#[cfg(target_arch = "x86_64")]
const HOOKABLE_TARGET_CODE: [u8; 32] = [
    0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, // nop x8
    0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, // nop x8
    0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, // nop x8
    0xb8, 42, 0x00, 0x00, 0x00, // mov eax, 42
    0xc3, 0x90, 0x90, // ret; nop; nop
];

#[cfg(target_arch = "aarch64")]
const SPIN_LOOP_CODE: [u8; 16] = [
    0x22, 0xfc, 0x9f, 0x08, // +0:  stlrb w2, [x1]  (entered = 1; w2 = 1 passed as arg 2)
    0x02, 0xfc, 0xdf, 0x08, // +4:  ldarb w2, [x0]  (load stop)
    0xe2, 0xff, 0xff, 0x34, // +8:  cbz   w2, -4    (loop strictly inside DETOUR_BYTES = 16)
    0xc0, 0x03, 0x5f, 0xd6, // +12: ret
];

#[cfg(target_arch = "aarch64")]
const SAFE_RET_PATCH: [u8; 16] = [
    0xc0, 0x03, 0x5f, 0xd6, 0xc0, 0x03, 0x5f, 0xd6, 0xc0, 0x03, 0x5f, 0xd6, 0xc0, 0x03, 0x5f,
    0xd6,
];

#[cfg(target_arch = "aarch64")]
const HOOKABLE_TARGET_CODE: [u8; 32] = [
    0x1f, 0x20, 0x03, 0xd5, // nop
    0x1f, 0x20, 0x03, 0xd5, // nop
    0x1f, 0x20, 0x03, 0xd5, // nop
    0x1f, 0x20, 0x03, 0xd5, // nop
    0x1f, 0x20, 0x03, 0xd5, // nop
    0x1f, 0x20, 0x03, 0xd5, // nop
    0x40, 0x05, 0x80, 0x52, // mov w0, #42
    0xc0, 0x03, 0x5f, 0xd6, // ret
];

const STRESS_SLED_LEN: usize = 1024;

/// Builds a 1024-byte trap-sled (`jmp +1016` over `ud2`/`brk #0`, returns 1) and a matching
/// 1024-byte slow-nop sled (`pause` on x86_64, `isb` on aarch64, returns 2). Spending several
/// microseconds per call inside the sled guarantees that unparked `B -> A` rewrites crash the
/// child process reliably with SIGILL/SIGTRAP, while parked rewrites never crash.
#[cfg(target_arch = "x86_64")]
fn build_stress_sleds() -> ([u8; STRESS_SLED_LEN], [u8; STRESS_SLED_LEN]) {
    let mut a = [0x0fu8; STRESS_SLED_LEN];
    // jmp rel32 to offset 1016: rel32 = 1016 - 5 = 1011 = 0x03f3.
    a[0..5].copy_from_slice(&[0xe9, 0xf3, 0x03, 0x00, 0x00]);
    let mut i = 5;
    while i + 1 < 1016 {
        a[i] = 0x0f;
        a[i + 1] = 0x0b; // ud2
        i += 2;
    }
    if i < 1016 {
        a[i] = 0xcc; // int3
    }
    a[1016..1024].copy_from_slice(&[0xb8, 0x01, 0x00, 0x00, 0x00, 0xc3, 0x90, 0x90]);

    let mut b = [0x90u8; STRESS_SLED_LEN];
    let mut j = 0;
    while j + 1 < 1016 {
        b[j] = 0xf3;
        b[j + 1] = 0x90; // pause
        j += 2;
    }
    b[1016..1024].copy_from_slice(&[0xb8, 0x02, 0x00, 0x00, 0x00, 0xc3, 0x90, 0x90]);
    (a, b)
}

#[cfg(target_arch = "aarch64")]
fn build_stress_sleds() -> ([u8; STRESS_SLED_LEN], [u8; STRESS_SLED_LEN]) {
    let mut a = [0u8; STRESS_SLED_LEN];
    let mut b = [0u8; STRESS_SLED_LEN];
    // Word 0 of A: `b +1016` (+254 instructions = 0x1400_00fe).
    a[0..4].copy_from_slice(&0x1400_00feu32.to_le_bytes());
    for word_idx in 1..254 {
        a[word_idx * 4..word_idx * 4 + 4].copy_from_slice(&0xd420_0000u32.to_le_bytes());
    }
    a[1016..1020].copy_from_slice(&0x5280_0020u32.to_le_bytes()); // mov w0, #1
    a[1020..1024].copy_from_slice(&0xd65f_03c0u32.to_le_bytes()); // ret

    for word_idx in 0..254 {
        b[word_idx * 4..word_idx * 4 + 4].copy_from_slice(&0xd503_3fdfu32.to_le_bytes()); // isb
    }
    b[1016..1020].copy_from_slice(&0x5280_0040u32.to_le_bytes()); // mov w0, #2
    b[1020..1024].copy_from_slice(&0xd65f_03c0u32.to_le_bytes()); // ret
    (a, b)
}

extern "C" fn dummy_detour() -> u32 {
    99
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        thread::sleep(Duration::from_millis(1));
    }
    pred()
}

struct SpinGuard {
    stop: Arc<AtomicBool>,
    exited: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl SpinGuard {
    fn spawn(code_addr: usize) -> Self {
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
        Self {
            stop,
            exited,
            handle: Some(handle),
        }
    }

    fn stop_and_assert_exit(mut self, msg: &str) {
        self.stop.store(true, Ordering::Release);
        let exited = wait_until(Duration::from_secs(2), || {
            self.exited.load(Ordering::Acquire)
        });
        if let Some(h) = self.handle.take() {
            h.join().expect("join spin worker");
        }
        assert!(exited, "{msg}");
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

struct StopJoinGuard {
    stop: Arc<AtomicBool>,
    handles: Vec<thread::JoinHandle<()>>,
}

impl Drop for StopJoinGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

fn run_in_child(env_key: &str, test_name: &str) {
    let exe = std::env::current_exe().expect("current_exe");
    let output = Command::new(exe)
        .env(env_key, "1")
        .args(["--exact", test_name, "--test-threads=1", "--nocapture"])
        .output()
        .expect("spawn child test process");
    assert!(
        output.status.success(),
        "child process for {test_name} crashed or failed ({:?}):\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn write_code_detects_thread_spinning_in_target_range() {
    let _serial = test_lock();
    let page = TrampolinePage::from_code(&SPIN_LOOP_CODE).expect("alloc spin page");
    let addr = page.as_ptr() as usize;
    let spinner = SpinGuard::spawn(addr);

    let t0 = Instant::now();
    // SAFETY: `addr` points to a mapped executable page of at least `SAFE_RET_PATCH.len()` bytes.
    let res = unsafe { write_code(addr, &SAFE_RET_PATCH) };
    let elapsed = t0.elapsed();

    spinner.stop_and_assert_exit(
        "spin worker stayed stuck (likely left suspended) after write_code returned",
    );

    assert!(
        matches!(res, Err(HookError::Busy { addr: err_addr }) if err_addr == addr),
        "expected write_code to refuse patching over a live spinning thread with Busy, got {res:?}"
    );
    // SAFETY: `page` is still live and readable for `SPIN_LOOP_CODE.len()` bytes.
    let after = unsafe { std::slice::from_raw_parts(page.as_ptr(), SPIN_LOOP_CODE.len()) };
    assert_eq!(
        after, &SPIN_LOOP_CODE,
        "target code bytes must remain untouched when a thread is inside the patch range"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "retry bound took too long: {elapsed:?}"
    );
}

#[test]
fn write_code_resumes_all_threads_on_success_and_error() {
    let _serial = test_lock();
    let page = TrampolinePage::from_code(&SPIN_LOOP_CODE).expect("alloc spin page");
    let addr = page.as_ptr() as usize;
    let hb_stop = Arc::new(AtomicBool::new(false));

    let mut counters = Vec::new();
    let mut hb_handles = Vec::new();
    for _ in 0..4 {
        let stop_c = Arc::clone(&hb_stop);
        let ctr = Arc::new(AtomicU64::new(0));
        let ctr_c = Arc::clone(&ctr);
        counters.push(ctr);
        hb_handles.push(thread::spawn(move || {
            while !stop_c.load(Ordering::Acquire) {
                ctr_c.fetch_add(1, Ordering::Relaxed);
                thread::yield_now();
            }
        }));
    }
    let _hb_guard = StopJoinGuard {
        stop: Arc::clone(&hb_stop),
        handles: hb_handles,
    };

    let assert_all_advancing = |phase: &str| {
        let snap: Vec<u64> = counters.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        let ok = wait_until(Duration::from_secs(2), || {
            counters
                .iter()
                .zip(&snap)
                .all(|(c, &prev)| c.load(Ordering::Relaxed) > prev)
        });
        assert!(ok, "one or more sibling threads stayed suspended after {phase}");
    };
    assert_all_advancing("initial startup");

    // 1) Error path: conflict retries exhausted while spin worker stays in target range.
    let spinner = SpinGuard::spawn(addr);
    // SAFETY: `addr` points to a mapped executable page.
    let conflict_res = unsafe { write_code(addr, &SAFE_RET_PATCH) };
    spinner.stop_and_assert_exit("spin worker was left suspended after conflict error");
    assert!(conflict_res.is_err(), "expected conflict error, got {conflict_res:?}");
    assert_all_advancing("conflict error path");

    // 2) Error path: OS memory protection failure on unmapped address while threads are parked.
    let bad_addr = page_size();
    // SAFETY: Unmapped low address; VirtualProtect/mprotect returns error before any copy.
    let protect_err = unsafe { write_code(bad_addr, &[0x90; 4]) };
    assert!(
        matches!(protect_err, Err(HookError::MemoryProtect { .. })),
        "expected MemoryProtect on unmapped address, got {protect_err:?}"
    );
    assert_all_advancing("protection error path");

    // 3) Success path: normal write_code when no thread is in the target range.
    // SAFETY: `addr` points to a mapped executable page and spin worker has exited.
    unsafe { write_code(addr, &SAFE_RET_PATCH) }.expect("write_code on idle page");
    assert_all_advancing("success path");
}

#[test]
fn write_code_stress_concurrent_rewrites_never_crash() {
    if std::env::var_os("PHENCORD_STRESS_CHILD").is_none() {
        let _serial = test_lock();
        run_in_child(
            "PHENCORD_STRESS_CHILD",
            "write_code_stress_concurrent_rewrites_never_crash",
        );
        return;
    }

    let (sled_a, sled_b) = build_stress_sleds();
    let page = TrampolinePage::from_code(&sled_b).expect("alloc stress page");
    let addr = page.as_ptr() as usize;
    let stop = Arc::new(AtomicBool::new(false));
    let total_calls = Arc::new(AtomicU64::new(0));

    let mut workers = Vec::with_capacity(2);
    for _ in 0..2 {
        let stop_c = Arc::clone(&stop);
        let calls_c = Arc::clone(&total_calls);
        workers.push(thread::spawn(move || {
            // SAFETY: `addr` always holds either `sled_a` (returns 1) or `sled_b` (returns 2),
            // swapped only while all sibling threads are parked outside `[addr, addr + 512)`.
            let target_fn: extern "C" fn() -> u32 = unsafe { std::mem::transmute(addr) };
            while !stop_c.load(Ordering::Acquire) {
                let v = target_fn();
                assert!(
                    v == 1 || v == 2,
                    "corrupted return value {v} during concurrent rewrite"
                );
                calls_c.fetch_add(1, Ordering::Relaxed);
                // Spend comparable time outside the sled so parking finds clean windows.
                for _ in 0..256 {
                    std::hint::spin_loop();
                }
            }
        }));
    }

    assert!(
        wait_until(Duration::from_secs(2), || total_calls.load(Ordering::Relaxed) > 0),
        "stress workers never started calling target function"
    );

    let mut successes = 0u32;
    let mut busy = 0u32;
    for i in 0..160u32 {
        let prev_calls = total_calls.load(Ordering::Relaxed);
        let next = if i % 2 == 0 { &sled_a } else { &sled_b };
        // SAFETY: `addr` is a mapped executable page with 1024 bytes.
        match unsafe { write_code(addr, next) } {
            Ok(()) => successes += 1,
            Err(HookError::Busy { .. }) => busy += 1,
            Err(other) => panic!("unexpected hook error during stress test: {other}"),
        }
        let _ = wait_until(Duration::from_millis(50), || {
            total_calls.load(Ordering::Relaxed) > prev_calls
        });
    }

    stop.store(true, Ordering::Release);
    for w in workers {
        w.join().expect("join stress worker");
    }

    assert!(
        successes >= 20,
        "expected >= 20 successful concurrent rewrites, got successes={successes} busy={busy}"
    );
}

#[test]
fn drop_leaks_trampoline_when_detach_is_busy() {
    if std::env::var_os("PHENCORD_TRAMP_CHILD").is_none() {
        let _serial = test_lock();
        run_in_child("PHENCORD_TRAMP_CHILD", "drop_leaks_trampoline_when_detach_is_busy");
        return;
    }

    let page = TrampolinePage::from_code(&HOOKABLE_TARGET_CODE).expect("alloc hook target");
    let target_addr = page.as_ptr() as usize;

    // SAFETY: `target_addr` holds 32 bytes of valid NOPs + `mov 42; ret`.
    let hook = unsafe { InlineHook::attach(target_addr, dummy_detour as *const () as usize) }
        .expect("attach hook");
    let tramp_addr = hook.trampoline();

    // Place a spin loop at `target_addr` so a worker stays strictly inside `[target, target + stolen)`
    // when `InlineHook::drop` calls `detach()`.
    // SAFETY: `target_addr` is our own mapped `TrampolinePage`.
    unsafe { write_code(target_addr, &SPIN_LOOP_CODE) }.expect("install spin stub");
    let spinner = SpinGuard::spawn(target_addr);

    // `Drop::drop` attempts `detach()`, receives `HookError::Busy`, and MUST leak the trampoline.
    drop(hook);

    spinner.stop_and_assert_exit("spin worker stuck after hook drop");

    // Restore valid tail code at `target_addr`, then call the leaked trampoline.
    // If `InlineHook::drop` had unmapped the trampoline, this call crashes with SIGSEGV/AV.
    // SAFETY: `target_addr` is our mapped page and `tramp_addr` must remain mapped and executable.
    unsafe { write_code(target_addr, &HOOKABLE_TARGET_CODE) }.expect("restore target code");
    let tramp_fn: extern "C" fn() -> u32 = unsafe { std::mem::transmute(tramp_addr) };
    assert_eq!(tramp_fn(), 42, "leaked trampoline returned wrong value");
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn write_code_detects_arm64_lr_inside_patch_range() {
    let _serial = test_lock();
    // Outlined-prologue stub at [0..16): `mov x4, x30; bl +60; mov x30, x4; ret`
    // Helper at [64..80) (outside [0..16)): `SPIN_LOOP_CODE` (`pc` outside, `lr == target + 8` inside).
    let mut code = [0u8; 80];
    code[0..4].copy_from_slice(&0xaa1e_03e4u32.to_le_bytes()); // mov x4, x30
    code[4..8].copy_from_slice(&0x9400_000fu32.to_le_bytes()); // bl +60 -> +64
    code[8..12].copy_from_slice(&0xaa04_03feu32.to_le_bytes()); // mov x30, x4
    code[12..16].copy_from_slice(&0xd65f_03c0u32.to_le_bytes()); // ret
    code[64..80].copy_from_slice(&SPIN_LOOP_CODE);

    // Safe 16-byte patch preserving `mov x30, x4; ret` at `+8` so even a buggy `Ok(())` lets
    // the worker return cleanly instead of hanging in `ret -> target + 8`.
    let mut safe_outlined_patch = [0u8; 16];
    safe_outlined_patch[0..4].copy_from_slice(&0xd503_201fu32.to_le_bytes()); // nop
    safe_outlined_patch[4..8].copy_from_slice(&0xd503_201fu32.to_le_bytes()); // nop
    safe_outlined_patch[8..12].copy_from_slice(&0xaa04_03feu32.to_le_bytes()); // mov x30, x4
    safe_outlined_patch[12..16].copy_from_slice(&0xd65f_03c0u32.to_le_bytes()); // ret

    let page = TrampolinePage::from_code(&code).expect("alloc outlined spin page");
    let target = page.as_ptr() as usize;
    let spinner = SpinGuard::spawn(target);

    // SAFETY: `target` points to a mapped executable page of at least 16 bytes.
    let res = unsafe { write_code(target, &safe_outlined_patch) };
    spinner.stop_and_assert_exit("outlined spin worker stayed stuck after write_code");

    assert!(
        matches!(res, Err(HookError::Busy { addr }) if addr == target),
        "expected Busy when parked thread lr points inside [target, target+16), got {res:?}"
    );
    // SAFETY: `page` is still live and readable for 16 bytes.
    let after = unsafe { std::slice::from_raw_parts(page.as_ptr(), 16) };
    assert_eq!(after, &code[..16], "target prologue must remain untouched");
}
