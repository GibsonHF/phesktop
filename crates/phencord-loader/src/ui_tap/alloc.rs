//! Discord's own allocator. Everything Phencord puts into Discord's elements and Discord frees
//! later (strings, `Rc` closures) has to come from it: Discord's `__rust_alloc` counts sizes and
//! is a different heap than the loader's.

use std::sync::atomic::{fence, AtomicUsize, Ordering};

use crate::gpui::SharedString;

type AllocFn = unsafe extern "C" fn(usize, usize) -> *mut u8;
type DeallocFn = unsafe extern "C" fn(*mut u8, usize, usize);

static ALLOC: AtomicUsize = AtomicUsize::new(0);
static DEALLOC: AtomicUsize = AtomicUsize::new(0);

/// Header of `ArcInner` and `RcBox`: the strong and the weak count.
const COUNTS: usize = 16;

/// # Safety
/// `alloc` and `dealloc` must be Discord's `__rust_alloc(size, align)` and
/// `__rust_dealloc(ptr, size, align)` in the running process.
pub(super) unsafe fn set(alloc: usize, dealloc: usize) {
    ALLOC.store(alloc, Ordering::Release);
    DEALLOC.store(dealloc, Ordering::Release);
}

fn alloc(size: usize, align: usize) -> Option<*mut u8> {
    #[cfg(test)]
    if let Some(ptr) = test_hooks::try_alloc(size, align) {
        return ptr;
    }
    let f = ALLOC.load(Ordering::Acquire);
    if f == 0 {
        return None;
    }
    // SAFETY: `f` is Discord's `__rust_alloc` (see `set`); size and align form a valid layout.
    let p = unsafe { std::mem::transmute::<usize, AllocFn>(f)(size, align) };
    (!p.is_null()).then_some(p)
}

/// # Safety
/// `p` must come from [`alloc`] with the same `size` and `align` and must not be used afterwards.
unsafe fn dealloc(p: *mut u8, size: usize, align: usize) {
    #[cfg(test)]
    if test_hooks::try_dealloc(p, size, align) {
        return;
    }
    let f = DEALLOC.load(Ordering::Acquire);
    if f != 0 {
        // SAFETY: `f` is Discord's `__rust_dealloc`; the caller upholds the layout contract.
        unsafe { std::mem::transmute::<usize, DeallocFn>(f)(p, size, align) };
    }
}

/// Allocates `(size, align)` bytes from Discord's allocator.
pub(super) fn alloc_bytes(size: usize, align: usize) -> Option<*mut u8> {
    if size == 0 || !align.is_power_of_two() {
        return None;
    }
    alloc(size, align)
}

/// Frees a block previously returned by [`alloc_bytes`] with the exact same `(size, align)`.
///
/// # Safety
/// `p` must have been returned by [`alloc_bytes`] with `(size, align)` and must not be accessed
/// afterwards.
pub(super) unsafe fn dealloc_bytes(p: *mut u8, size: usize, align: usize) {
    // SAFETY: forwarded contract.
    unsafe { dealloc(p, size, align) };
}

/// Allocates a `Box<T>` payload from Discord's allocator for a `Box<dyn Fn>` whose vtable reports
/// `size_of::<T>()` and `align_of::<T>()`, so Discord frees it with the exact same layout.
pub(super) fn box_value<T: Copy>(value: T) -> Option<*mut u8> {
    let size = std::mem::size_of::<T>();
    let align = std::mem::align_of::<T>();
    if size == 0 {
        return None;
    }
    let p = alloc(size, align)?;
    // SAFETY: fresh allocation of `size` bytes aligned to `align`.
    unsafe { p.cast::<T>().write(value) };
    Some(p)
}

/// # Safety
/// `src` must be readable for `size` bytes.
pub(crate) unsafe fn owned_copy(src: *const u8, size: usize) -> Option<*mut u8> {
    let p = alloc_bytes(size, 8)?;
    unsafe { p.copy_from_nonoverlapping(src, size) };
    Some(p)
}

#[cfg(test)]
pub(crate) unsafe fn free_bytes(p: *mut u8, size: usize, align: usize) {
    unsafe { dealloc(p, size, align) };
}

/// Size of `ArcInner<str>` for `len` bytes of text, as `Arc<str>` computes it when it frees.
const fn arc_str_size(len: usize) -> usize {
    (COUNTS + len).next_multiple_of(8)
}

/// A `SharedString` Discord can own and free: inline up to 23 bytes, otherwise an `Arc<str>`
/// from Discord's allocator. `None` before the UI tap knows the allocator.
pub(crate) fn owned_shared_string(s: &str) -> Option<SharedString> {
    if let Some(inline) = SharedString::from_inline(s) {
        return Some(inline);
    }
    let p = alloc(arc_str_size(s.len()), 8)?;
    // SAFETY: `p` is a fresh allocation of `arc_str_size(len)` bytes aligned to 8: the two
    // counts and then the text fit.
    unsafe {
        p.cast::<usize>().write(1);
        p.add(8).cast::<usize>().write(1);
        std::ptr::copy_nonoverlapping(s.as_ptr(), p.add(COUNTS), s.len());
    }
    Some(SharedString::from_arc_parts(p, s.len()))
}

/// Drops a `SharedString` the way Discord does: only the `Arc<str>` variant owns memory.
///
/// # Safety
/// `ss` must point at an owned, initialised `SharedString` that nobody reads afterwards.
pub(super) unsafe fn drop_shared_string(ss: *mut u8) {
    // SAFETY: `ss` is a valid `SharedString` per the contract; tag at 0, `(inner, len)` at 8.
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
    // SAFETY: `inner` is a live `ArcInner<str>`: strong count at 0, weak count at 8.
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
    // SAFETY: last reference gone; Discord's allocator gave `inner` with exactly this layout.
    unsafe { dealloc(inner, arc_str_size(len), 8) };
}

/// `RcBox { strong: 1, weak: 1, value }` from Discord's allocator for an `Rc<dyn Fn>` whose vtable
/// reports `size_of::<T>()` and `align_of::<T>()`, so that Discord frees it with the same layout.
pub(crate) fn rc_box<T: Copy>(value: T) -> Option<*mut u8> {
    let (size, align, offset) = rc_box_layout::<T>();
    let p = alloc(size, align)?;
    // SAFETY: fresh allocation of `size` bytes aligned to `align`, large enough for the counts
    // and `value` at `offset`, which is aligned for `T`.
    unsafe {
        p.cast::<usize>().write(1);
        p.add(8).cast::<usize>().write(1);
        p.add(offset).cast::<T>().write(value);
    }
    Some(p)
}

/// `(size, align, value offset)` of `RcBox<T>`, the way `Rc` lays it out.
pub(super) const fn rc_box_layout<T>() -> (usize, usize, usize) {
    let value_align = std::mem::align_of::<T>();
    let align = if value_align > 8 { value_align } else { 8 };
    let offset = COUNTS.next_multiple_of(value_align);
    (
        (offset + std::mem::size_of::<T>()).next_multiple_of(align),
        align,
        offset,
    )
}

/// Gives up one reference of an `Rc` whose value needs no drop (`Rc<Cell<bool>>`, 24 bytes).
///
/// # Safety
/// `rc` must point at a live `RcBox` of that type, used on the current thread only.
pub(super) unsafe fn rc_release_flag(rc: *mut usize) {
    // SAFETY: per the contract `rc` points at `RcBox { strong, weak, Cell<bool> }`.
    unsafe {
        let strong = *rc - 1;
        *rc = strong;
        if strong != 0 {
            return;
        }
        let weak = *rc.add(1) - 1;
        *rc.add(1) = weak;
        if weak == 0 {
            let (size, align, _) = rc_box_layout::<std::cell::Cell<bool>>();
            dealloc(rc.cast(), size, align);
        }
    }
}

#[cfg(test)]
pub(super) mod test_hooks {
    use std::alloc::{alloc as std_alloc, dealloc as std_dealloc, Layout};
    use std::cell::RefCell;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Tracker {
        active: bool,
        live: HashMap<usize, (usize, usize)>,
        allocs: usize,
        deallocs: usize,
        mismatched_deallocs: usize,
    }

    thread_local! {
        static TRACKER: RefCell<Tracker> = RefCell::new(Tracker::default());
    }

    /// Installs a thread-local tracked allocator simulating Discord's heap, so tests can run in
    /// parallel and assert exact allocation/deallocation layout balance with zero leaks.
    pub(crate) struct Guard;

    impl Guard {
        pub(crate) fn install() -> Self {
            TRACKER.with(|t| {
                let mut tr = t.borrow_mut();
                tr.active = true;
                tr.live.clear();
                tr.allocs = 0;
                tr.deallocs = 0;
                tr.mismatched_deallocs = 0;
            });
            Self
        }

        pub(crate) fn stats(&self) -> (usize, usize, usize, usize) {
            TRACKER.with(|t| {
                let tr = t.borrow();
                (tr.allocs, tr.deallocs, tr.live.len(), tr.mismatched_deallocs)
            })
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            TRACKER.with(|t| {
                let mut tr = t.borrow_mut();
                for (addr, (size, align)) in tr.live.drain() {
                    if let Ok(layout) = Layout::from_size_align(size, align) {
                        // SAFETY: every entry in `live` was allocated via `std_alloc(layout)`.
                        unsafe { std_dealloc(addr as *mut u8, layout) };
                    }
                }
                tr.active = false;
            });
        }
    }

    pub(super) fn try_alloc(size: usize, align: usize) -> Option<Option<*mut u8>> {
        TRACKER.with(|t| {
            let mut tr = t.borrow_mut();
            if !tr.active {
                return None;
            }
            let Ok(layout) = Layout::from_size_align(size, align) else {
                return Some(None);
            };
            // SAFETY: `layout` is valid and non-zero (checked by `alloc_bytes` / `box_value` / `rc_box`).
            let p = unsafe { std_alloc(layout) };
            if p.is_null() {
                return Some(None);
            }
            tr.allocs += 1;
            tr.live.insert(p as usize, (size, align));
            Some(Some(p))
        })
    }

    pub(super) fn try_dealloc(p: *mut u8, size: usize, align: usize) -> bool {
        TRACKER.with(|t| {
            let mut tr = t.borrow_mut();
            if !tr.active {
                return false;
            }
            match tr.live.remove(&(p as usize)) {
                Some((s, a)) if s == size && a == align => {
                    tr.deallocs += 1;
                    if let Ok(layout) = Layout::from_size_align(s, a) {
                        // SAFETY: matched an entry allocated with `std_alloc(layout)`.
                        unsafe { std_dealloc(p, layout) };
                    }
                }
                Some((s, a)) => {
                    tr.mismatched_deallocs += 1;
                    if let Ok(layout) = Layout::from_size_align(s, a) {
                        // SAFETY: free using the original layout to avoid UB in tests.
                        unsafe { std_dealloc(p, layout) };
                    }
                }
                None => {
                    tr.mismatched_deallocs += 1;
                }
            }
            true
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{arc_str_size, rc_box_layout};

    #[test]
    fn layouts_match_std() {
        assert_eq!(arc_str_size(0), 16);
        assert_eq!(arc_str_size(24), 40);
        assert_eq!(arc_str_size(25), 48);
        assert_eq!(rc_box_layout::<[u64; 2]>(), (32, 8, 16));
        assert_eq!(rc_box_layout::<std::cell::Cell<bool>>(), (24, 8, 16));
        #[allow(dead_code)]
        #[repr(align(16))]
        struct A16([u8; 16]);
        assert_eq!(rc_box_layout::<A16>(), (32, 16, 16));
    }
}
