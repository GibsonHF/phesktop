//! Redirects calls made through a pointer in memory, such as an import table slot or a COM vtable
//! entry.
//!
//! Needs no room in the called function, so it also covers exports that only forward to another
//! module.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::{memory, HookError, Result};

/// Publishes the pointer stored at `slot` into `orig` and then replaces it with `detour`.
///
/// Calling it again for a slot that already holds `detour` changes nothing.
///
/// # Safety
/// `slot` must be a readable, pointer-aligned address that callers load a function pointer from,
/// and `detour` must have the ABI of that function and live as long as the slot is used.
pub unsafe fn hook_pointer_slot(slot: usize, detour: usize, orig: &AtomicUsize) -> Result<()> {
    if slot == 0 || !slot.is_multiple_of(align_of::<AtomicUsize>()) {
        return Err(HookError::InvalidTarget { addr: slot });
    }
    // SAFETY: The caller guarantees an aligned, readable pointer at `slot`.
    let current = unsafe { &*(slot as *const AtomicUsize) }.load(Ordering::Acquire);
    if current == 0 || detour == 0 {
        return Err(HookError::InvalidTarget { addr: slot });
    }
    if current == detour {
        return Ok(());
    }
    // A call may arrive as soon as the slot is written, the detour must find the original by then.
    orig.store(current, Ordering::Release);
    // SAFETY: `slot` is valid per the contract above, the write itself is a single atomic store.
    unsafe { memory::write_pointer(slot, detour) }
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;

    use super::*;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    #[repr(C)]
    #[derive(Default)]
    struct MemoryInfo {
        base: usize,
        allocation_base: usize,
        allocation_protect: u32,
        partition_id: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        kind: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn VirtualAlloc(addr: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
        fn VirtualProtect(addr: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
        fn VirtualQuery(addr: *const c_void, info: *mut MemoryInfo, len: usize) -> usize;
        fn VirtualFree(addr: *mut c_void, size: usize, kind: u32) -> i32;
    }

    type Unary = extern "system" fn(usize) -> usize;

    extern "system" fn add_one(x: usize) -> usize {
        x + 1
    }

    static ORIG: AtomicUsize = AtomicUsize::new(0);

    extern "system" fn times_ten_after_orig(x: usize) -> usize {
        // SAFETY: `hook_pointer_slot` published the previous pointer, `add_one`, before
        // redirecting.
        let orig: Unary = unsafe { std::mem::transmute(ORIG.load(Ordering::Acquire)) };
        orig(x) * 10
    }

    fn call_through(slot: usize) -> usize {
        // SAFETY: The test slot always holds one of the two functions above.
        let f: Unary =
            unsafe { std::mem::transmute((*(slot as *const AtomicUsize)).load(Ordering::Acquire)) };
        f(4)
    }

    fn protection(addr: usize) -> u32 {
        let mut info = MemoryInfo::default();
        // SAFETY: `info` is a correctly sized out-buffer for `VirtualQuery`.
        let len =
            unsafe { VirtualQuery(addr as *const c_void, &mut info, size_of::<MemoryInfo>()) };
        assert_ne!(len, 0);
        info.protect
    }

    /// An import table page is read-only, the slot must still change and the page stay read-only.
    #[test]
    fn redirects_calls_through_a_read_only_slot() {
        let _serial = crate::memory::test_lock();
        // SAFETY: A private page of this test, written before it becomes read-only and freed at
        // the end.
        let page = unsafe {
            VirtualAlloc(
                std::ptr::null_mut(),
                4096,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
        };
        assert!(!page.is_null());
        let slot = page as usize + 64;
        // SAFETY: `slot` lies inside the writable page allocated above.
        unsafe {
            (*(slot as *const AtomicUsize)).store(add_one as *const () as usize, Ordering::Release)
        };
        let mut old = 0;
        // SAFETY: Changes the protection of the page allocated above.
        assert_ne!(
            unsafe { VirtualProtect(page, 4096, PAGE_READONLY, &mut old) },
            0
        );
        assert_eq!(call_through(slot), 5);

        // SAFETY: `slot` holds a function pointer and the detour has the same ABI.
        unsafe { hook_pointer_slot(slot, times_ten_after_orig as *const () as usize, &ORIG) }
            .unwrap();
        assert_eq!(ORIG.load(Ordering::Acquire), add_one as *const () as usize);
        assert_eq!(call_through(slot), 50);
        assert_eq!(protection(slot), PAGE_READONLY);

        // A second call finds the detour in place and keeps the original.
        // SAFETY: Same slot and detour as above.
        unsafe { hook_pointer_slot(slot, times_ten_after_orig as *const () as usize, &ORIG) }
            .unwrap();
        assert_eq!(ORIG.load(Ordering::Acquire), add_one as *const () as usize);
        assert_eq!(call_through(slot), 50);

        // SAFETY: Releases the page allocated above.
        assert_ne!(unsafe { VirtualFree(page, 0, MEM_RELEASE) }, 0);
    }

    #[test]
    fn rejects_slots_that_cannot_hold_a_function() {
        let unused = AtomicUsize::new(0);
        let empty = AtomicUsize::new(0);
        let slot = &empty as *const AtomicUsize as usize;
        // SAFETY: Each case fails the checks before anything is written.
        unsafe {
            assert!(hook_pointer_slot(0, add_one as *const () as usize, &unused).is_err());
            assert!(hook_pointer_slot(slot + 1, add_one as *const () as usize, &unused).is_err());
            assert!(hook_pointer_slot(slot, add_one as *const () as usize, &unused).is_err());
            empty.store(add_one as *const () as usize, Ordering::Release);
            assert!(hook_pointer_slot(slot, 0, &unused).is_err());
        }
        assert_eq!(unused.load(Ordering::Acquire), 0);
        assert_eq!(empty.load(Ordering::Acquire), add_one as *const () as usize);
    }
}
