//! Low-level helpers for reading, deduplicating, growing, and clearing GPUI listener `Vec`s.

use std::ffi::c_void;
use std::mem::{align_of, size_of};

use super::super::alloc;
use super::super::TapSyms;
use super::{ClickData, MouseData, CLICK_RC_OFFSET};

/// `Interactivity` listener `Vec` layout: `{ cap: usize @0, ptr: *mut [usize; 2] @8, len @0x10 }`.
pub(super) const FAT_PTR_SIZE: usize = 2 * size_of::<usize>();
pub(super) const FAT_PTR_ALIGN: usize = align_of::<usize>();
/// Sanity cap on an `Interactivity` listener vector length before touching it.
const MAX_LISTENER_VEC_LEN: usize = 4096;

/// # Safety
/// `vec_ptr` must point to a readable 24-byte Rust `Vec<[usize; 2]>` header.
pub(super) unsafe fn read_vec(vec_ptr: *const u8) -> Option<(usize, *mut [usize; 2], usize)> {
    // SAFETY: `vec_ptr` points to a Rust `Vec` `{ cap @0, ptr @8, len @0x10 }`.
    let (cap, ptr, len) = unsafe {
        (
            vec_ptr.cast::<usize>().read_unaligned(),
            vec_ptr.add(8).cast::<*mut [usize; 2]>().read_unaligned(),
            vec_ptr.add(16).cast::<usize>().read_unaligned(),
        )
    };
    if len > cap || len > MAX_LISTENER_VEC_LEN || (len > 0 && ptr.is_null()) {
        return None;
    }
    Some((cap, ptr, len))
}

/// # Safety
/// `vec_ptr` must point to a live `Vec<Rc<dyn Fn>>` whose Phencord entries match `CLICK_LISTENER_VTBL`.
pub(super) unsafe fn has_click_entry(vec_ptr: *const u8, vtbl: usize, payload: ClickData) -> bool {
    // SAFETY: forwarded `vec_ptr` precondition from `has_click_entry`.
    let Some((_, ptr, len)) = (unsafe { read_vec(vec_ptr) }) else {
        return false;
    };
    for i in 0..len {
        // SAFETY: `i < len` and `ptr` is valid for `len` entries.
        let [data, vt] = unsafe { ptr.add(i).read_unaligned() };
        if vt == vtbl && data != 0 {
            // SAFETY: matching `&CLICK_LISTENER_VTBL` proves `data` is our `RcBox<ClickData>`.
            let existing = unsafe {
                (data as *const u8)
                    .add(CLICK_RC_OFFSET)
                    .cast::<ClickData>()
                    .read_unaligned()
            };
            if existing == payload {
                return true;
            }
        }
    }
    false
}

/// # Safety
/// `vec_ptr` must point to a live `Vec<Box<dyn Fn>>` whose Phencord entries match `MOUSE_LISTENER_VTBL`.
pub(super) unsafe fn has_mouse_entry(vec_ptr: *const u8, vtbl: usize, payload: MouseData) -> bool {
    // SAFETY: forwarded `vec_ptr` precondition from `has_mouse_entry`.
    let Some((_, ptr, len)) = (unsafe { read_vec(vec_ptr) }) else {
        return false;
    };
    for i in 0..len {
        // SAFETY: `i < len` and `ptr` is valid for `len` entries.
        let [data, vt] = unsafe { ptr.add(i).read_unaligned() };
        if vt == vtbl && data != 0 {
            // SAFETY: matching `&MOUSE_LISTENER_VTBL` proves `data` is our `Box<MouseData>`.
            let existing = unsafe { (data as *const MouseData).read_unaligned() };
            if existing == payload {
                return true;
            }
        }
    }
    false
}

/// Appends one fat pointer `[data, vtbl]` to a GPUI `Vec`, growing via Discord's allocator.
///
/// # Safety
/// `vec_ptr` must point to an exclusively borrowed live Discord-allocated `Vec<[usize; 2]>`.
pub(super) unsafe fn push_fat_ptr(vec_ptr: *mut u8, entry: [usize; 2]) -> bool {
    // SAFETY: forwarded `vec_ptr` precondition from `push_fat_ptr`.
    let Some((cap, mut ptr, len)) = (unsafe { read_vec(vec_ptr) }) else {
        return false;
    };
    if len >= MAX_LISTENER_VEC_LEN {
        return false;
    }
    if len == cap {
        let Some(new_cap) = cap.checked_mul(2).map(|c| c.max(4)) else {
            return false;
        };
        let Some(new_bytes) = new_cap.checked_mul(FAT_PTR_SIZE) else {
            return false;
        };
        let Some(raw_new) = alloc::alloc_bytes(new_bytes, FAT_PTR_ALIGN) else {
            return false;
        };
        let new_ptr = raw_new.cast::<[usize; 2]>();
        // SAFETY: `new_ptr` holds `new_cap >= len` elements; old buffer has `len` initialised
        // entries and was allocated with `(cap * FAT_PTR_SIZE, FAT_PTR_ALIGN)` when `cap > 0`.
        unsafe {
            if len > 0 && !ptr.is_null() {
                std::ptr::copy_nonoverlapping(ptr, new_ptr, len);
            }
            if cap > 0 && !ptr.is_null() {
                alloc::dealloc_bytes(ptr.cast(), cap * FAT_PTR_SIZE, FAT_PTR_ALIGN);
            }
            vec_ptr.cast::<usize>().write_unaligned(new_cap);
            vec_ptr
                .add(8)
                .cast::<*mut [usize; 2]>()
                .write_unaligned(new_ptr);
        }
        ptr = new_ptr;
    }
    if ptr.is_null() {
        return false;
    }
    // SAFETY: `len < cap` and `ptr` points to a valid allocation of `cap` fat pointers.
    unsafe {
        ptr.add(len).write_unaligned(entry);
        vec_ptr.add(16).cast::<usize>().write_unaligned(len + 1);
    }
    true
}

/// Drops every `Box<dyn Fn>` entry in a GPUI listener `Vec` and resets its length to 0 while
/// keeping the backing buffer intact for Discord's `Vec::drop`.
///
/// # Safety
/// `vec_ptr` must point to an exclusively borrowed live Discord-allocated `Vec<Box<dyn Fn>>`.
unsafe fn clear_box_listeners(vec_ptr: *mut u8) {
    // SAFETY: forwarded `vec_ptr` precondition from `clear_box_listeners`.
    let Some((_, ptr, len)) = (unsafe { read_vec(vec_ptr) }) else {
        return;
    };
    if len == 0 {
        return;
    }
    // Reset length before running destructors so an unwind cannot double-drop entries.
    // SAFETY: `vec_ptr + 16` is the `len` field of the live `Vec`.
    unsafe { vec_ptr.add(16).cast::<usize>().write_unaligned(0) };
    for i in 0..len {
        // SAFETY: `i < len` and `ptr` holds `len` initialised `Box<dyn Fn>` fat pointers.
        let [data, vt] = unsafe { ptr.add(i).read_unaligned() };
        if vt == 0 {
            continue;
        }
        // SAFETY: `vt` is a Rust trait-object vtable `{ drop_in_place: Option<fn(*mut c_void)>,
        // size: usize, align: usize, .. }`. Rust emits NULL in slot 0 when `!needs_drop::<T>()`.
        let (drop_raw, size, align) = unsafe {
            let v = vt as *const usize;
            (*v, *v.add(1), *v.add(2))
        };
        // SAFETY: we took ownership of `[data, vt]` when zeroing `len`; run optional destructor
        // then free non-ZST heap boxes with Discord's deallocator.
        unsafe {
            if drop_raw != 0 {
                let drop_fn: unsafe extern "C" fn(*mut c_void) = std::mem::transmute(drop_raw);
                drop_fn(data as *mut c_void);
            }
            if size > 0 && data != 0 && align.is_power_of_two() {
                alloc::dealloc_bytes(data as *mut u8, size, align);
            }
        }
    }
}

/// Strips mouse listeners and mouse-occlusion from a decorative `phencord-ui-icon-*` `Div`
/// rendered via `Mana::Button` so clicks pass cleanly through to its parent container.
///
/// # Safety
/// `inter` must be a live `Interactivity` of a `Div` not yet laid out; `syms` must match it.
pub(crate) unsafe fn strip_icon_interactivity(inter: *mut u8, syms: &TapSyms) {
    if let Some(off) = syms.mouse_down_vec_off {
        // SAFETY: `inter + off` is the live `Vec<Box<dyn Fn>>` of `mouse_down_listeners`.
        unsafe { clear_box_listeners(inter.add(off)) };
    }
    if let Some(off) = syms.mouse_up_vec_off {
        // SAFETY: `inter + off` is the live `Vec<Box<dyn Fn>>` of `mouse_up_listeners`.
        unsafe { clear_box_listeners(inter.add(off)) };
    }
    if let Some(off) = syms.occlude_off {
        // SAFETY: `inter + off` is the `HitboxBehavior` byte (`0 = Normal`).
        unsafe { *inter.add(off) = 0 };
    }
}
