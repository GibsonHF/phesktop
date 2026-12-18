//! Low-level Rust/C ABI call trampolines and canary-guarded `sret` out-buffers for Discord FFI.
//!
//! Every `unsafe` block in this module isolates a single raw ABI transition or register-level call
//! matching the Windows x64 and macOS arm64 Discord Phoenix calling conventions.

use std::sync::atomic::{AtomicU64, Ordering};

/// Trailing sentinel placed immediately after every `sret` out-buffer to detect unexpected struct
/// growth in future Discord Phoenix builds before we read or drop the returned value.
pub(super) const OUT_BUF_CANARY: u64 = 0x5048_434E_5259_A55A;

static CANARY_CLOBBER_COUNT: AtomicU64 = AtomicU64::new(0);

/// 16-byte-aligned indirect-return (`sret`) out-buffer with headroom and a trailing `u64` canary.
///
/// Using `#[repr(C, align(16))]` guarantees alignment for structs containing pointers, `usize`,
/// 128-bit `TypeId`s, and SIMD copies; keeping `N` larger than the known Discord struct size gives
/// margin while `canary` catches overflows past `N`.
#[repr(C, align(16))]
pub(super) struct OutBuf<const N: usize> {
    pub(super) data: [u8; N],
    canary: u64,
}

impl<const N: usize> OutBuf<N> {
    pub(super) const fn new() -> Self {
        Self {
            data: [0u8; N],
            canary: OUT_BUF_CANARY,
        }
    }

    #[inline]
    pub(super) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.data.as_mut_ptr()
    }

    #[inline]
    pub(super) fn as_ptr(&self) -> *const u8 {
        self.data.as_ptr()
    }

    /// Returns `true` iff the trailing canary is untouched; logs an error and returns `false` if
    /// the callee wrote past the expected buffer size.
    pub(super) fn check_canary(&self, what: &'static str) -> bool {
        // SAFETY: Reading `self.canary` via volatile prevents the compiler from folding the
        // sentinel check away across opaque FFI writes to `self.data.as_mut_ptr()`.
        let observed = unsafe { std::ptr::read_volatile(&raw const self.canary) };
        if observed == OUT_BUF_CANARY {
            return true;
        }
        let n = CANARY_CLOBBER_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        log::error!(
            "actions: {what} sret out-buffer canary clobbered (expected={OUT_BUF_CANARY:#x}, got={observed:#x}, count={n})"
        );
        false
    }

    #[cfg(test)]
    pub(super) fn corrupt_canary_for_test(&mut self) {
        self.canary ^= 1;
    }
}

/// Calls a 1-arg Rust-ABI function returning two 64-bit words in `rax:rdx` (x64) / `x0:x1` (arm64).
///
/// # Safety
/// - `f` must be a valid executable function pointer in this process matching the Rust ABI
///   `fn(usize) -> (usize, usize)` (two pointer-sized return words in registers).
/// - `a0` must satisfy all preconditions of `f` (valid pointer/handle, UI-thread & borrow rules).
/// - On Windows x64, `sub rsp, 0x20` allocates the required shadow space without SEH unwind tables;
///   unwinding across an FFI boundary into Discord is already fatal, and callers must only invoke
///   non-unwinding or fail-closed targets.
pub(super) unsafe fn call_ret2_1(f: usize, a0: usize) -> (usize, usize) {
    #[cfg(all(target_arch = "x86_64", target_os = "windows"))]
    // SAFETY: Win64 ABI passes arg0 in `rcx`, requires 32-byte shadow space (`sub/add rsp, 0x20`,
    // keeping 16-byte alignment), and Rust ABI returns two 64-bit words in `rax:rdx`. Caller
    // guarantees `f` is a valid non-unwinding target matching this signature and `a0` is valid.
    unsafe {
        let (r0, r1): (usize, usize);
        std::arch::asm!(
            "sub rsp, 0x20",
            "call {f}",
            "add rsp, 0x20",
            f = in(reg) f,
            inout("rcx") a0 => _,
            lateout("rax") r0,
            lateout("rdx") r1,
            clobber_abi("win64"),
        );
        (r0, r1)
    }
    #[cfg(all(target_arch = "x86_64", not(target_os = "windows")))]
    // SAFETY: SysV x64 ABI passes arg0 in `rdi` and returns two 64-bit words in `rax:rdx`. Caller
    // guarantees `f` is a valid target matching this signature and `a0` is valid.
    unsafe {
        let (r0, r1): (usize, usize);
        std::arch::asm!(
            "call {f}",
            f = in(reg) f,
            inout("rdi") a0 => _,
            lateout("rax") r0,
            lateout("rdx") r1,
            clobber_abi("sysv64"),
        );
        (r0, r1)
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: AAPCS64 passes arg0 in `x0` and returns two 64-bit words in `x0:x1`. Caller
    // guarantees `f` is a valid target matching this signature and `a0` is valid.
    unsafe {
        let (r0, r1): (usize, usize);
        std::arch::asm!(
            "blr {f}",
            f = in(reg) f,
            inout("x0") a0 => r0,
            lateout("x1") r1,
            clobber_abi("C"),
        );
        (r0, r1)
    }
}

/// Calls a 2-arg Rust-ABI function returning two 64-bit words in `rax:rdx` (x64) / `x0:x1` (arm64).
///
/// # Safety
/// - `f` must be a valid executable function pointer in this process matching the Rust ABI
///   `fn(usize, usize) -> (usize, usize)`.
/// - `a0` and `a1` must satisfy all preconditions of `f` (valid pointers/handles, UI-thread rules).
/// - On Windows x64, `sub rsp, 0x20` allocates shadow space without SEH unwind metadata; callers
///   must only target non-unwinding Discord functions.
pub(super) unsafe fn call_ret2_2(f: usize, a0: usize, a1: usize) -> (usize, usize) {
    #[cfg(all(target_arch = "x86_64", target_os = "windows"))]
    // SAFETY: Win64 ABI passes `(a0, a1)` in `(rcx, rdx)` with 32-byte shadow space and Rust ABI
    // returns two 64-bit words in `rax:rdx`. Caller guarantees `f`, `a0`, and `a1` are valid.
    unsafe {
        let (r0, r1): (usize, usize);
        std::arch::asm!(
            "sub rsp, 0x20",
            "call {f}",
            "add rsp, 0x20",
            f = in(reg) f,
            inout("rcx") a0 => _,
            inout("rdx") a1 => r1,
            lateout("rax") r0,
            clobber_abi("win64"),
        );
        (r0, r1)
    }
    #[cfg(all(target_arch = "x86_64", not(target_os = "windows")))]
    // SAFETY: SysV x64 ABI passes `(a0, a1)` in `(rdi, rsi)` and returns two 64-bit words in
    // `rax:rdx`. Caller guarantees `f`, `a0`, and `a1` are valid.
    unsafe {
        let (r0, r1): (usize, usize);
        std::arch::asm!(
            "call {f}",
            f = in(reg) f,
            inout("rdi") a0 => _,
            inout("rsi") a1 => _,
            lateout("rax") r0,
            lateout("rdx") r1,
            clobber_abi("sysv64"),
        );
        (r0, r1)
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: AAPCS64 passes `(a0, a1)` in `(x0, x1)` and returns two 64-bit words in `x0:x1`.
    // Caller guarantees `f`, `a0`, and `a1` are valid.
    unsafe {
        let (r0, r1): (usize, usize);
        std::arch::asm!(
            "blr {f}",
            f = in(reg) f,
            inout("x0") a0 => r0,
            inout("x1") a1 => r1,
            clobber_abi("C"),
        );
        (r0, r1)
    }
}

/// Calls a 3-arg Rust-ABI function returning two 64-bit words in `rax:rdx` (x64) / `x0:x1` (arm64).
///
/// # Safety
/// - `f` must be a valid executable function pointer in this process matching the Rust ABI
///   `fn(usize, usize, usize) -> (usize, usize)`.
/// - `a0`, `a1`, and `a2` must satisfy all preconditions of `f`.
/// - On Windows x64, `sub rsp, 0x20` allocates shadow space without SEH unwind metadata; callers
///   must only target non-unwinding Discord functions.
pub(super) unsafe fn call_ret2_3(f: usize, a0: usize, a1: usize, a2: usize) -> (usize, usize) {
    #[cfg(all(target_arch = "x86_64", target_os = "windows"))]
    // SAFETY: Win64 ABI passes `(a0, a1, a2)` in `(rcx, rdx, r8)` with 32-byte shadow space and
    // Rust ABI returns two 64-bit words in `rax:rdx`. Caller guarantees `f` and args are valid.
    unsafe {
        let (r0, r1): (usize, usize);
        std::arch::asm!(
            "sub rsp, 0x20",
            "call {f}",
            "add rsp, 0x20",
            f = in(reg) f,
            inout("rcx") a0 => _,
            inout("rdx") a1 => r1,
            inout("r8") a2 => _,
            lateout("rax") r0,
            clobber_abi("win64"),
        );
        (r0, r1)
    }
    #[cfg(all(target_arch = "x86_64", not(target_os = "windows")))]
    // SAFETY: SysV x64 ABI passes `(a0, a1, a2)` in `(rdi, rsi, rdx)` and returns two 64-bit words
    // in `rax:rdx`. Caller guarantees `f` and args are valid.
    unsafe {
        let (r0, r1): (usize, usize);
        std::arch::asm!(
            "call {f}",
            f = in(reg) f,
            inout("rdi") a0 => _,
            inout("rsi") a1 => _,
            inout("rdx") a2 => r1,
            lateout("rax") r0,
            clobber_abi("sysv64"),
        );
        (r0, r1)
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: AAPCS64 passes `(a0, a1, a2)` in `(x0, x1, x2)` and returns two 64-bit words in
    // `x0:x1`. Caller guarantees `f` and args are valid.
    unsafe {
        let (r0, r1): (usize, usize);
        std::arch::asm!(
            "blr {f}",
            f = in(reg) f,
            inout("x0") a0 => r0,
            inout("x1") a1 => r1,
            inout("x2") a2 => _,
            clobber_abi("C"),
        );
        (r0, r1)
    }
}

/// Calls an indirect-return (`sret`) function taking `(out, a0)` (`rcx`/`rdi` on x64, `x8` on arm64).
///
/// # Safety
/// - `f` must be a valid executable function pointer taking one argument `a0` and writing an
///   indirect return value to `out` (in `rcx`/`rdi` on x64, `x8` on arm64).
/// - `out` must point to a writable, properly aligned buffer (e.g. [`OutBuf`]) large enough for the
///   callee's return type.
/// - `a0` must satisfy all preconditions of `f`.
pub(super) unsafe fn call_sret_1(f: usize, out: *mut u8, a0: usize) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: On x86_64 (both Win64 and SysV), the hidden `sret` pointer is passed as the first
    // integer argument (`rcx`/`rdi`) and `a0` as the second (`rdx`/`rsi`). Caller guarantees `f`,
    // `out`, and `a0` satisfy the target's ABI and buffer-size requirements.
    unsafe {
        let func: unsafe extern "C" fn(*mut u8, usize) = std::mem::transmute(f);
        func(out, a0);
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: On AAPCS64, the hidden `sret` pointer is passed in `x8` and `a0` in `x0`. Caller
    // guarantees `f`, `out`, and `a0` satisfy the target's ABI and buffer-size requirements.
    unsafe {
        std::arch::asm!(
            "blr {f}",
            f = in(reg) f,
            inout("x8") out => _,
            inout("x0") a0 => _,
            clobber_abi("C"),
        );
    }
}

/// Calls an indirect-return (`sret`) function taking `(out, a0, a1)` (`rcx`/`rdi` on x64, `x8` on arm64).
///
/// # Safety
/// - `f` must be a valid executable function pointer taking `(a0, a1)` and writing an indirect
///   return value to `out` (in `rcx`/`rdi` on x64, `x8` on arm64).
/// - `out` must point to a writable, properly aligned buffer (e.g. [`OutBuf`]) large enough for the
///   callee's return type.
/// - `a0` and `a1` must satisfy all preconditions of `f`.
pub(super) unsafe fn call_sret_2(f: usize, out: *mut u8, a0: usize, a1: usize) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: On x86_64 (both Win64 and SysV), the hidden `sret` pointer is passed as the first
    // integer argument and `(a0, a1)` as arguments 2 and 3. Caller guarantees `f`, `out`, `a0`,
    // and `a1` satisfy the target's ABI and buffer-size requirements.
    unsafe {
        let func: unsafe extern "C" fn(*mut u8, usize, usize) = std::mem::transmute(f);
        func(out, a0, a1);
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: On AAPCS64, the hidden `sret` pointer is passed in `x8` and `(a0, a1)` in `(x0, x1)`.
    // Caller guarantees `f`, `out`, `a0`, and `a1` satisfy the target's ABI and buffer-size rules.
    unsafe {
        std::arch::asm!(
            "blr {f}",
            f = in(reg) f,
            inout("x8") out => _,
            inout("x0") a0 => _,
            inout("x1") a1 => _,
            clobber_abi("C"),
        );
    }
}

/// Calls a 0-arg indirect-return (`sret`) function (`rcx`/`rdi` = out on x64, `x8` = out on arm64).
///
/// # Safety
/// - `f` must be a valid executable function pointer writing an indirect return value to `out`.
/// - `out` must point to a writable, properly aligned buffer large enough for the callee's return type.
pub(super) unsafe fn call_sret_0(f: usize, out: *mut u8) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: On x86_64 (Win64 & SysV), the hidden `sret` pointer is the first integer arg.
    unsafe {
        let func: unsafe extern "C" fn(*mut u8) = std::mem::transmute(f);
        func(out);
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: On AAPCS64, the hidden `sret` pointer is passed in `x8`.
    unsafe {
        std::arch::asm!(
            "blr {f}",
            f = in(reg) f,
            inout("x8") out => _,
            clobber_abi("C"),
        );
    }
}

/// Calls an indirect-return (`sret`) function taking `(out, a0, a1, a2)`.
/// # Safety: `f` must be a valid `(out, a0, a1, a2)` target and `out` sized for the return type.
pub(super) unsafe fn call_sret_3(f: usize, out: *mut u8, a0: usize, a1: usize, a2: usize) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: On x86_64, `sret` is arg 0 and `a0..=a2` occupy integer slots 1..=3.
    unsafe {
        let func: unsafe extern "C" fn(*mut u8, usize, usize, usize) = std::mem::transmute(f);
        func(out, a0, a1, a2);
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: On AAPCS64, `sret` is in `x8` and `a0..=a2` in `x0..=x2`.
    unsafe {
        std::arch::asm!(
            "blr {f}",
            f = in(reg) f,
            inout("x8") out => _,
            inout("x0") a0 => _,
            inout("x1") a1 => _,
            inout("x2") a2 => _,
            clobber_abi("C"),
        );
    }
}

/// Calls an indirect-return (`sret`) function taking `(out, a0, a1, a2, a3)`.
/// # Safety: `f` must match `(out, a0..=a3)` and `out` must fit the return type.
pub(super) unsafe fn call_sret_4(
    f: usize,
    out: *mut u8,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: On x86_64, `sret` is arg 0 and `a0..=a3` occupy integer/stack slots 1..=4.
    unsafe {
        let func: unsafe extern "C" fn(*mut u8, usize, usize, usize, usize) =
            std::mem::transmute(f);
        func(out, a0, a1, a2, a3);
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: On AAPCS64, `sret` is passed in `x8` and `a0..=a3` in `x0..=x3`.
    unsafe {
        std::arch::asm!(
            "blr {f}",
            f = in(reg) f,
            inout("x8") out => _,
            inout("x0") a0 => _,
            inout("x1") a1 => _,
            inout("x2") a2 => _,
            inout("x3") a3 => _,
            clobber_abi("C"),
        );
    }
}

/// Calls an indirect-return (`sret`) function taking `(out, a0, a1, a2, a3, a4)`.
/// # Safety: `f` must match `(out, a0..=a4)` and `out` must fit the return type.
pub(super) unsafe fn call_sret_5(
    f: usize,
    out: *mut u8,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: On x86_64, `sret` is arg 0 and `a0..=a4` occupy integer/stack slots 1..=5.
    unsafe {
        let func: unsafe extern "C" fn(*mut u8, usize, usize, usize, usize, usize) =
            std::mem::transmute(f);
        func(out, a0, a1, a2, a3, a4);
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: On AAPCS64, `sret` is passed in `x8` and `a0..=a4` in `x0..=x4`.
    unsafe {
        std::arch::asm!(
            "blr {f}",
            f = in(reg) f,
            inout("x8") out => _,
            inout("x0") a0 => _,
            inout("x1") a1 => _,
            inout("x2") a2 => _,
            inout("x3") a3 => _,
            inout("x4") a4 => _,
            clobber_abi("C"),
        );
    }
}

/// Calls a 6-arg Rust-ABI function returning two 64-bit words in `rax:rdx` (x64) / `x0:x1` (arm64).
///
/// # Safety
/// - `f` must be a valid executable non-unwinding function pointer matching
///   `fn(usize, usize, usize, usize, usize, usize) -> (usize, usize)`.
/// - `a0..=a5` must satisfy all preconditions of `f`.
pub(super) unsafe fn call_ret2_6(
    f: usize,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
) -> (usize, usize) {
    #[cfg(all(target_arch = "x86_64", target_os = "windows"))]
    // SAFETY: Win64 passes `a0..=a3` in `rcx,rdx,r8,r9` and `a4,a5` at `[rsp+0x20]/[rsp+0x28]`
    // above 32-byte shadow space (`sub rsp, 0x30` preserves 16-byte stack alignment); returns `rax:rdx`.
    unsafe {
        let (r0, r1): (usize, usize);
        std::arch::asm!(
            "sub rsp, 0x30",
            "mov [rsp + 0x20], {a4}",
            "mov [rsp + 0x28], {a5}",
            "call {f}",
            "add rsp, 0x30",
            f = in(reg) f,
            a4 = in(reg) a4,
            a5 = in(reg) a5,
            inout("rcx") a0 => _,
            inout("rdx") a1 => r1,
            inout("r8") a2 => _,
            inout("r9") a3 => _,
            lateout("rax") r0,
            clobber_abi("win64"),
        );
        (r0, r1)
    }
    #[cfg(all(target_arch = "x86_64", not(target_os = "windows")))]
    // SAFETY: SysV x64 passes `a0..=a5` in `rdi,rsi,rdx,rcx,r8,r9` and returns `rax:rdx`.
    unsafe {
        let (r0, r1): (usize, usize);
        std::arch::asm!(
            "call {f}",
            f = in(reg) f,
            inout("rdi") a0 => _,
            inout("rsi") a1 => _,
            inout("rdx") a2 => r1,
            inout("rcx") a3 => _,
            inout("r8") a4 => _,
            inout("r9") a5 => _,
            lateout("rax") r0,
            clobber_abi("sysv64"),
        );
        (r0, r1)
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: AAPCS64 passes `a0..=a5` in `x0..=x5` and returns two 64-bit words in `x0:x1`.
    unsafe {
        let (r0, r1): (usize, usize);
        std::arch::asm!(
            "blr {f}",
            f = in(reg) f,
            inout("x0") a0 => r0,
            inout("x1") a1 => r1,
            inout("x2") a2 => _,
            inout("x3") a3 => _,
            inout("x4") a4 => _,
            inout("x5") a5 => _,
            clobber_abi("C"),
        );
        (r0, r1)
    }
}
