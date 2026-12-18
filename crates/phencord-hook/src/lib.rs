//! Cross-platform native inline hooking and code patching for Desktop Phoenix
//! (`macos`, `linux`, `windows` on `aarch64` and `x86_64`).

pub mod memory;
#[cfg(target_os = "windows")]
pub mod slot;

#[cfg(target_arch = "aarch64")]
pub mod arm64;
#[cfg(target_arch = "x86_64")]
pub mod x64;

use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicUsize, Ordering};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum HookError {
    #[error("memory protection failed at {addr:#x} (code {code})")]
    MemoryProtect { addr: usize, code: i32 },
    #[error("target code at {addr:#x} remained busy across thread-parking retries")]
    Busy { addr: usize },
    #[error("executable trampoline allocation failed")]
    TrampolineAlloc,
    #[error("unsupported instruction at {addr:#x} (word {word:#010x})")]
    UnsupportedInstruction { addr: usize, word: u32 },
    #[error("invalid hook target address {addr:#x}")]
    InvalidTarget { addr: usize },
    #[error("hook engine not supported on this target architecture")]
    UnsupportedArch,
}

pub type Result<T> = std::result::Result<T, HookError>;

/// Overwrites arbitrary code bytes at `target` using OS memory protection + icache flush.
///
/// # Safety
/// Caller must ensure `target` points to valid executable code and no thread is
/// concurrently executing partially overwritten instructions.
pub unsafe fn patch_bytes(target: usize, bytes: &[u8]) -> Result<Vec<u8>> {
    if target == 0 || bytes.is_empty() {
        return Err(HookError::InvalidTarget { addr: target });
    }
    let mut original = vec![0u8; bytes.len()];
    unsafe {
        std::ptr::copy_nonoverlapping(target as *const u8, original.as_mut_ptr(), bytes.len());
        memory::write_code(target, bytes)?;
    }
    Ok(original)
}

/// Patches a function entry to immediately return `true` (`1` in return register).
///
/// # Safety
/// Caller must ensure `target` is the entry address of a function with sufficient space
/// (8 bytes on `aarch64`, 3 bytes on `x86_64`).
pub unsafe fn patch_return_true(target: usize) -> Result<Vec<u8>> {
    #[cfg(target_arch = "aarch64")]
    const RETURN_TRUE: [u8; 8] = [0x20, 0x00, 0x80, 0x52, 0xc0, 0x03, 0x5f, 0xd6];
    #[cfg(target_arch = "x86_64")]
    const RETURN_TRUE: [u8; 3] = [0xb0, 0x01, 0xc3];

    unsafe { patch_bytes(target, &RETURN_TRUE) }
}

/// Wraps a host function that uses indirect return (`sret` in `x8` on AArch64,
/// arg 0 on x86-64) so Rust can call it uniformly with `sret` as the first argument.
pub fn sret_caller(target: usize) -> Result<usize> {
    if target == 0 {
        return Err(HookError::InvalidTarget { addr: target });
    }
    #[cfg(target_arch = "aarch64")]
    {
        arm64::make_sret_caller(target)
    }
    #[cfg(target_arch = "x86_64")]
    {
        Ok(target)
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        Err(HookError::UnsupportedArch)
    }
}

/// Active inline function detour with a callable trampoline for the original function.
pub struct InlineHook {
    target: usize,
    original: Vec<u8>,
    trampoline: ManuallyDrop<memory::TrampolinePage>,
    entry_thunk: Option<ManuallyDrop<memory::TrampolinePage>>,
    detached: bool,
}

impl InlineHook {
    /// Installs an inline detour at `target` redirecting execution to `detour`.
    ///
    /// # Safety
    /// `target` must be a valid function entry with matching ABI to `detour`.
    pub unsafe fn attach(target: usize, detour: usize) -> Result<Self> {
        unsafe { Self::attach_maybe_slot(target, detour, false, None) }
    }

    /// Installs an inline detour at `target` and publishes the trampoline address into `slot`
    /// with `Ordering::Release` strictly *before* patching `target`, eliminating runtime attach races.
    ///
    /// # Safety
    /// `target` must be a valid function entry with matching ABI to `detour`.
    pub unsafe fn attach_into(target: usize, detour: usize, slot: &AtomicUsize) -> Result<Self> {
        unsafe { Self::attach_maybe_slot(target, detour, false, Some(slot)) }
    }

    /// Installs an inline detour for a host function using indirect `sret` return (`x8` on AArch64,
    /// arg 0 on x86-64), exposing `sret` as the first argument to `detour` and to `trampoline()`.
    ///
    /// # Safety
    /// `target` must be a valid sret-returning function entry with matching arguments to `detour`.
    pub unsafe fn attach_sret(target: usize, detour: usize) -> Result<Self> {
        unsafe { Self::attach_maybe_slot(target, detour, true, None) }
    }

    /// Race-free variant of [`Self::attach_sret`] that stores the trampoline into `slot`
    /// with `Ordering::Release` strictly *before* overwriting `target`'s prologue.
    ///
    /// # Safety
    /// `target` must be a valid sret-returning function entry with matching arguments to `detour`.
    pub unsafe fn attach_sret_into(
        target: usize,
        detour: usize,
        slot: &AtomicUsize,
    ) -> Result<Self> {
        unsafe { Self::attach_maybe_slot(target, detour, true, Some(slot)) }
    }

    #[cfg(target_arch = "x86_64")]
    /// # Safety
    /// `target` must be a valid function entry; `handler` must be sound to run on its registers.
    pub unsafe fn attach_mid_into(
        target: usize,
        handler: x64::MidHandler,
        slot: &AtomicUsize,
    ) -> Result<Self> {
        unsafe { x64::attach_mid_with_slot(target, handler, Some(slot)) }
    }

    unsafe fn attach_maybe_slot(
        target: usize,
        detour: usize,
        sret: bool,
        slot: Option<&AtomicUsize>,
    ) -> Result<Self> {
        if target == 0 || detour == 0 {
            return Err(HookError::InvalidTarget { addr: target });
        }
        #[cfg(target_arch = "aarch64")]
        {
            let _ = Ordering::Release;
            if sret {
                unsafe { arm64::attach_sret_with_slot(target, detour, slot) }
            } else {
                unsafe { arm64::attach_with_slot(target, detour, slot) }
            }
        }
        #[cfg(target_arch = "x86_64")]
        {
            let _ = (sret, Ordering::Release);
            unsafe { x64::attach_with_slot(target, detour, slot) }
        }
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        {
            let _ = (sret, slot, Ordering::Release);
            Err(HookError::UnsupportedArch)
        }
    }

    /// Callable address of the trampoline that invokes the original function.
    #[inline]
    pub fn trampoline(&self) -> usize {
        self.trampoline.as_ptr() as usize
    }

    /// Original function address that was hooked.
    #[inline]
    pub fn target(&self) -> usize {
        self.target
    }

    /// Restores the original prologue bytes at `target`.
    /// The trampoline page remains allocated until `InlineHook` is dropped (or leaked).
    ///
    /// # Safety
    /// Same concurrency guarantees as `attach`.
    pub unsafe fn detach(&mut self) -> Result<()> {
        if self.detached {
            return Ok(());
        }
        unsafe {
            memory::write_code(self.target, &self.original)?;
        }
        self.detached = true;
        Ok(())
    }

    /// Leaks the hook so the trampoline remains valid for the lifetime of the process.
    pub fn leak(self) -> usize {
        let tramp = self.trampoline();
        std::mem::forget(self);
        tramp
    }
}

impl Drop for InlineHook {
    fn drop(&mut self) {
        // SAFETY: `self.target` was patched by `attach`; `detach()` restores the saved prologue
        // under thread parking when still attached.
        if !self.detached && unsafe { self.detach() }.is_err() {
            // Target prologue still jumps into `trampoline` / `entry_thunk`; leak both pages
            // so concurrent callers never jump into unmapped memory.
            return;
        }
        // SAFETY: `detach` succeeded (or was already completed), so `target` no longer jumps
        // into `trampoline` / `entry_thunk`, and `Drop::drop` executes at most once.
        unsafe {
            ManuallyDrop::drop(&mut self.trampoline);
            if let Some(thunk) = self.entry_thunk.as_mut() {
                ManuallyDrop::drop(thunk);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[inline(never)]
    extern "C" fn sample_gate() -> u8 {
        // Enough instructions to ensure >= 16 bytes even under optimization.
        std::hint::black_box(0u8)
    }

    #[inline(never)]
    extern "C" fn add_numbers(a: u64, b: u64) -> u64 {
        let x = std::hint::black_box(a.wrapping_add(b));
        let y = std::hint::black_box(x ^ 0x1234);
        std::hint::black_box(y ^ 0x1234)
    }

    static ORIG_ADD: AtomicUsize = AtomicUsize::new(0);

    extern "C" fn detour_add(a: u64, b: u64) -> u64 {
        let orig: extern "C" fn(u64, u64) -> u64 =
            unsafe { std::mem::transmute(ORIG_ADD.load(Ordering::Acquire)) };
        orig(a, b) + 100
    }

    #[test]
    fn live_patch_return_true_works() {
        let _serial = crate::memory::test_lock();
        assert_eq!(sample_gate(), 0);
        let addr = sample_gate as *const () as usize;
        let orig = unsafe { patch_return_true(addr).expect("patch_return_true") };
        assert_eq!(sample_gate(), 1);
        unsafe {
            patch_bytes(addr, &orig).expect("restore");
        }
        assert_eq!(sample_gate(), 0);
    }

    #[test]
    fn live_inline_hook_and_trampoline_work() {
        let _serial = crate::memory::test_lock();
        assert_eq!(add_numbers(10, 20), 30);
        let target = add_numbers as *const () as usize;
        let detour = detour_add as *const () as usize;
        let mut hook = unsafe { InlineHook::attach(target, detour).expect("attach") };
        ORIG_ADD.store(hook.trampoline(), Ordering::Release);
        assert_eq!(add_numbers(10, 20), 130);
        unsafe { hook.detach().expect("detach") };
        assert_eq!(add_numbers(10, 20), 30);
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct BigOut {
        a: u64,
        b: u64,
        c: u64,
        d: u64,
        e: u64,
        f: u64,
    }

    #[inline(never)]
    extern "C" fn build_big(x: u64, y: u64, z: u64) -> BigOut {
        let s = std::hint::black_box(x.wrapping_add(y));
        BigOut {
            a: s,
            b: y,
            c: z,
            d: s ^ z,
            e: x.wrapping_mul(3),
            f: 0xdead_beef,
        }
    }

    static ORIG_BIG: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn detour_big(out: *mut BigOut, x: u64, y: u64, z: u64) -> *mut BigOut {
        let orig: unsafe extern "C" fn(*mut BigOut, u64, u64, u64) -> *mut BigOut =
            unsafe { std::mem::transmute(ORIG_BIG.load(Ordering::Acquire)) };
        unsafe {
            orig(out, x + 10, y, z);
            (*out).f = 0xcafe_babe;
        }
        out
    }

    #[test]
    fn live_sret_caller_and_attach_sret_work() {
        let _serial = crate::memory::test_lock();
        let direct = build_big(1, 2, 3);
        assert_eq!(direct.a, 3);
        assert_eq!(direct.f, 0xdead_beef);

        let wrapped = sret_caller(build_big as *const () as usize).expect("sret_caller");
        let f: unsafe extern "C" fn(*mut BigOut, u64, u64, u64) -> *mut BigOut =
            unsafe { std::mem::transmute(wrapped) };
        let mut slot = BigOut {
            a: 0,
            b: 0,
            c: 0,
            d: 0,
            e: 0,
            f: 0,
        };
        unsafe { f(&mut slot, 1, 2, 3) };
        assert_eq!(slot, direct);

        let mut hook = unsafe {
            InlineHook::attach_sret(
                build_big as *const () as usize,
                detour_big as *const () as usize,
            )
            .expect("attach_sret")
        };
        ORIG_BIG.store(hook.trampoline(), Ordering::Release);
        let hooked = build_big(1, 2, 3);
        assert_eq!(hooked.a, 13);
        assert_eq!(hooked.b, 2);
        assert_eq!(hooked.c, 3);
        assert_eq!(hooked.f, 0xcafe_babe);
        unsafe { hook.detach().expect("detach") };
        assert_eq!(build_big(1, 2, 3), direct);
    }

    #[inline(never)]
    extern "C" fn mul_numbers(a: u64, b: u64) -> u64 {
        let p = std::hint::black_box(a.wrapping_mul(b));
        let q = std::hint::black_box(p ^ 0x5678);
        std::hint::black_box(q ^ 0x5678)
    }

    static ORIG_MUL: AtomicUsize = AtomicUsize::new(0);

    extern "C" fn detour_mul(a: u64, b: u64) -> u64 {
        let tramp = ORIG_MUL.load(Ordering::Acquire);
        assert_ne!(tramp, 0, "trampoline must be published before target is patched");
        let orig: extern "C" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(tramp) };
        orig(a, b) + 7
    }

    #[test]
    fn attach_into_publishes_trampoline_before_patch_and_drop_detaches() {
        let _serial = crate::memory::test_lock();
        assert_eq!(mul_numbers(6, 7), 42);
        ORIG_MUL.store(0, Ordering::Release);
        {
            let hook = unsafe {
                InlineHook::attach_into(
                    mul_numbers as *const () as usize,
                    detour_mul as *const () as usize,
                    &ORIG_MUL,
                )
                .expect("attach_into")
            };
            // `ORIG_MUL` must already be populated without any post-attach store.
            assert_eq!(ORIG_MUL.load(Ordering::Acquire), hook.trampoline());
            assert_eq!(mul_numbers(6, 7), 49);
            // Dropping `hook` automatically restores original prologue.
        }
        assert_eq!(mul_numbers(6, 7), 42);
    }

    #[test]
    fn attach_rejects_intra_prologue_branch_target() {
        let _serial = crate::memory::test_lock();
        #[cfg(target_arch = "aarch64")]
        let code: [u8; 16] = [
            0x02, 0x00, 0x00, 0x14, // b +8 (targets byte offset 8 inside 16-byte prologue)
            0x1f, 0x20, 0x03, 0xd5, // nop
            0x20, 0x00, 0x80, 0x52, // mov w0, #1
            0xc0, 0x03, 0x5f, 0xd6, // ret
        ];
        #[cfg(target_arch = "x86_64")]
        let code: [u8; 16] = [
            0xeb, 0x04, // jmp short +4 (targets offset 6 inside 14-byte prologue)
            0x90, 0x90, 0x90, 0x90, // nop x4
            0xb8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1
            0xc3, // ret
            0x90, 0x90, 0x90, 0x90,
        ];

        let page = memory::TrampolinePage::from_code(&code).expect("alloc test code page");
        let err = unsafe {
            InlineHook::attach(page.as_ptr() as usize, detour_mul as *const () as usize)
        };
        assert!(
            matches!(err, Err(HookError::UnsupportedInstruction { .. })),
            "expected UnsupportedInstruction for intra-prologue branch"
        );
    }
}
