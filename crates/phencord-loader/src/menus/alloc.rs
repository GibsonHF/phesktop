//! Discord-allocator `SharedString` and `RcBox<MenuActionPayload>` helpers for context menus.

use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{fence, AtomicUsize, Ordering};

use crate::gpui::SharedString;

use super::registry;

const RC_HEADER_SIZE: usize = 16;

type AllocFn = unsafe extern "C" fn(usize, usize) -> *mut u8;
type DeallocFn = unsafe extern "C" fn(*mut u8, usize, usize);

static DISCORD_ALLOC: AtomicUsize = AtomicUsize::new(0);
static DISCORD_DEALLOC: AtomicUsize = AtomicUsize::new(0);

/// Sets Discord's `__rust_alloc` and `__rust_dealloc` function addresses for menu allocations.
///
/// # Safety
/// Both addresses must be valid Discord allocator entry points matching `(size, align) -> *mut u8`
/// and `(*mut u8, size, align)` in the current process.
pub(super) unsafe fn set_allocator(alloc: usize, dealloc: usize) {
    DISCORD_ALLOC.store(alloc, Ordering::Release);
    DISCORD_DEALLOC.store(dealloc, Ordering::Release);
}

/// Allocates `size` bytes aligned to `align` from Discord's heap.
pub(super) fn discord_alloc(size: usize, align: usize) -> Option<*mut u8> {
    let f = DISCORD_ALLOC.load(Ordering::Acquire);
    if f == 0 || size == 0 {
        return None;
    }
    // SAFETY: `f` is Discord's `__rust_alloc` installed by `set_allocator` for valid `(size, align)`.
    let ptr = unsafe { std::mem::transmute::<usize, AllocFn>(f)(size, align) };
    (!ptr.is_null()).then_some(ptr)
}

/// Frees memory previously obtained from [`discord_alloc`] with the exact same `(size, align)`.
///
/// # Safety
/// `ptr` must have been returned by `discord_alloc(size, align)` and must not be used afterward.
pub(super) unsafe fn discord_dealloc(ptr: *mut u8, size: usize, align: usize) {
    let f = DISCORD_DEALLOC.load(Ordering::Acquire);
    if f != 0 && !ptr.is_null() {
        // SAFETY: `f` is Discord's `__rust_dealloc`; caller upholds layout and uniqueness.
        unsafe { std::mem::transmute::<usize, DeallocFn>(f)(ptr, size, align) };
    }
}

const fn arc_str_size(len: usize) -> usize {
    (RC_HEADER_SIZE + len).next_multiple_of(8)
}

/// Builds an owned `SharedString` (inline when `<= 23` bytes, else `Arc<str>` on Discord's heap).
pub(super) fn owned_shared_string(s: &str) -> Option<SharedString> {
    if let Some(inline) = SharedString::from_inline(s) {
        return Some(inline);
    }
    let ptr = discord_alloc(arc_str_size(s.len()), 8)?;
    // SAFETY: `ptr` is a fresh `arc_str_size(len)`-byte, 8-byte-aligned buffer from Discord's heap.
    unsafe {
        ptr.cast::<usize>().write(1);
        ptr.add(8).cast::<usize>().write(1);
        std::ptr::copy_nonoverlapping(s.as_ptr(), ptr.add(RC_HEADER_SIZE), s.len());
    }
    Some(SharedString::from_arc_parts(ptr, s.len()))
}

/// Writes an owned `SharedString` to `dst` (24 bytes).
///
/// # Safety
/// `dst` must point to 24 writable bytes.
pub(super) unsafe fn write_shared_string(dst: *mut u8, ss: SharedString) {
    // SAFETY: caller guarantees 24 writable bytes; `SharedString` is `#[repr(C, align(8))]` (24 B).
    unsafe {
        std::ptr::copy_nonoverlapping((&raw const ss).cast::<u8>(), dst, 24);
    }
}

/// Drops one local reference to a `SharedString` created via [`owned_shared_string`].
///
/// # Safety
/// `ss` must point to a valid 24-byte `SharedString` whose local ownership is being released.
pub(super) unsafe fn drop_owned_shared_string(ss: *const u8) {
    // SAFETY: caller guarantees `ss` points at a valid 24-byte `SharedString`.
    let (tag, inner, len) = unsafe {
        (
            *ss,
            ss.add(8).cast::<*mut u8>().read_unaligned(),
            ss.add(16).cast::<usize>().read_unaligned(),
        )
    };
    if tag != SharedString::ARC || inner.is_null() {
        return;
    }
    // SAFETY: `inner` is a live `ArcInner<str>` with atomic strong/weak counts at `+0` and `+8`.
    let (strong, weak) = unsafe {
        (
            &*inner.cast::<AtomicUsize>(),
            &*inner.add(8).cast::<AtomicUsize>(),
        )
    };
    if strong.fetch_sub(1, Ordering::Release) != 1 {
        return;
    }
    fence(Ordering::Acquire);
    if weak.fetch_sub(1, Ordering::Release) != 1 {
        return;
    }
    fence(Ordering::Acquire);
    // SAFETY: final ref dropped; `inner` came from `discord_alloc(arc_str_size(len), 8)`.
    unsafe { discord_dealloc(inner, arc_str_size(len), 8) };
}

/// Reads a Discord `gpui::SharedString` (24 bytes) without taking ownership.
///
/// # Safety
/// `p` must be null or point to a valid live 24-byte `SharedString`.
pub(super) unsafe fn read_shared_str<'a>(p: *const u8) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    // SAFETY: caller guarantees `p` is a live `SharedString`.
    unsafe {
        let tag = *p;
        let (ptr, len) = match tag {
            0..=0x17 => (p.add(1), tag as usize),
            0x18 => (
                p.add(8).cast::<*const u8>().read_unaligned(),
                p.add(16).cast::<usize>().read_unaligned(),
            ),
            0x19 => {
                let inner = p.add(8).cast::<*const u8>().read_unaligned();
                if (inner as usize) <= 0x10000 {
                    return None;
                }
                (
                    inner.add(RC_HEADER_SIZE),
                    p.add(16).cast::<usize>().read_unaligned(),
                )
            }
            _ => return None,
        };
        if len == 0 {
            return Some("");
        }
        if (ptr as usize) <= 0x10000 || len > 64 * 1024 {
            return None;
        }
        std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).ok()
    }
}

/// Payload stored inside Discord's `RcBox<MenuActionPayload>` (`size = 8`, `align = 8`).
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct MenuActionPayload {
    pub(super) slot_id: u64,
}

const RC_PAYLOAD_SIZE: usize = RC_HEADER_SIZE + std::mem::size_of::<MenuActionPayload>();
const RC_PAYLOAD_ALIGN: usize = 8;

/// Allocates an `RcBox<MenuActionPayload>` (`strong = 1`, `weak = 1`) on Discord's heap.
pub(super) fn alloc_action_rc(slot_id: u64) -> Option<*mut u8> {
    let ptr = discord_alloc(RC_PAYLOAD_SIZE, RC_PAYLOAD_ALIGN)?;
    // SAFETY: `ptr` is a fresh 24-byte, 8-byte-aligned buffer for `{ strong, weak, slot_id }`.
    unsafe {
        ptr.cast::<usize>().write(1);
        ptr.add(8).cast::<usize>().write(1);
        ptr.add(RC_HEADER_SIZE)
            .cast::<MenuActionPayload>()
            .write(MenuActionPayload { slot_id });
    }
    Some(ptr)
}

/// Drops one local strong reference to an `RcBox<MenuActionPayload>` created by [`alloc_action_rc`].
///
/// # Safety
/// `rc_ptr` must be a live `RcBox<MenuActionPayload>` from [`alloc_action_rc`] used on the UI thread.
pub(super) unsafe fn release_local_action_rc(rc_ptr: *mut u8) {
    if rc_ptr.is_null() {
        return;
    }
    // SAFETY: `rc_ptr` holds non-atomic `Rc` strong/weak `usize` counts at `+0` and `+8`.
    unsafe {
        let strong_ptr = rc_ptr.cast::<usize>();
        let strong = (*strong_ptr).saturating_sub(1);
        *strong_ptr = strong;
        if strong != 0 {
            return;
        }
        menu_action_drop(rc_ptr.add(RC_HEADER_SIZE));
        let weak_ptr = rc_ptr.add(8).cast::<usize>();
        let weak = (*weak_ptr).saturating_sub(1);
        *weak_ptr = weak;
        if weak == 0 {
            discord_dealloc(rc_ptr, RC_PAYLOAD_SIZE, RC_PAYLOAD_ALIGN);
        }
    }
}

pub(super) unsafe extern "C" fn menu_action_drop(data: *mut u8) {
    if data.is_null() {
        return;
    }
    // SAFETY: Discord invokes vtable `drop_in_place` with `rc_ptr + 16`, pointing to `MenuActionPayload`.
    let payload = unsafe { data.cast::<MenuActionPayload>().read() };
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        registry::release_slot(payload.slot_id);
    }));
}

pub(super) unsafe extern "C" fn app_menu_call(data: *const u8, _window: *mut u8, _app: *mut u8) {
    if data.is_null() {
        return;
    }
    // SAFETY: Discord invokes Pipeline 1 `Fn(&mut Window, &mut App)` with a live `MenuActionPayload`.
    let payload = unsafe { data.cast::<MenuActionPayload>().read() };
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        registry::invoke_slot(payload.slot_id);
    }));
}

pub(super) unsafe extern "C" fn hosted_menu_call(
    data: *const u8,
    _event: *const u8,
    _window: *mut u8,
    _app: *mut u8,
) {
    if data.is_null() {
        return;
    }
    // SAFETY: Discord invokes Pipeline 2 `Fn(&MenuActionEvent, &mut Window, &mut App)` with a live payload.
    let payload = unsafe { data.cast::<MenuActionPayload>().read() };
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        registry::invoke_slot(payload.slot_id);
    }));
}
