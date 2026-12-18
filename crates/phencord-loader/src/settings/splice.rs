//! `2.0.101686+` inlined-`Vec::push` fallback helpers for User Settings:
//! - `push_overlay_elem`: appends onto `RawVecAnyElement` via either `Vec::push` or `RawVec::grow_one`.
//! - `sidebar_entries_detour`: splices the Phencord Settings category + 6 rows into `Vec<Entry>`
//!   when `Vec<Entry>::push` was inlined into `sidebar_render`.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::Ordering;

use crate::gpui::{self, RawAnyElement, Scratch};

use super::entries::build_phencord_entries;
use super::{
    RawVecAnyElement, Rows, ENTRY_GROW_ONE, ENTRY_SIZE, IN_SIDEBAR, MAX_ENTRY,
    NEXT_CATEGORY_LABEL, ORIG_SIDEBAR_ENTRIES, OVERLAY_GROW_ONE, OVERLAY_VEC_PUSH, ROWS,
};

#[repr(C)]
pub(super) struct RawVecEntry {
    pub(super) cap: usize,
    pub(super) ptr: *mut u8,
    pub(super) len: usize,
}

pub(super) type OverlayGrowOneFn = unsafe extern "C" fn(vec: *mut RawVecAnyElement);
pub(super) type EntryGrowOneFn = unsafe extern "C" fn(vec: *mut RawVecEntry);
pub(super) type SidebarEntriesFn = unsafe extern "C" fn(
    sret: *mut c_void,
    a0: usize,
    a1: usize,
    entries1: *mut RawVecEntry,
    entries2: *mut RawVecEntry,
    window: *mut c_void,
    cx: *mut c_void,
) -> *mut c_void;

/// Appends `elem` to Discord's `Vec<AnyElement>` using either `Vec::push` (`2.0.101081`) or
/// `RawVec::grow_one` + direct tail write (`2.0.101686+`).
///
/// # Safety
/// `vec` must point to a valid mutable Discord `RawVecAnyElement`.
pub(super) unsafe fn push_overlay_elem(vec: *mut RawVecAnyElement, mut elem: RawAnyElement) {
    if let Some(push_any) = OVERLAY_VEC_PUSH.get().copied() {
        // SAFETY: `push_any` is Discord's verified `Vec<AnyElement>::push`.
        unsafe { push_any(vec, &raw mut elem) };
        return;
    }
    let Some(grow_one) = OVERLAY_GROW_ONE.get().copied() else {
        return;
    };
    // SAFETY: `vec` is a live Discord `Vec<AnyElement>` (`{ cap, ptr, len }`); `grow_one` expands
    // capacity via Discord's allocator before writing `elem` into `ptr[len]`.
    unsafe {
        if (*vec).len == (*vec).cap {
            grow_one(vec);
        }
        let len = (*vec).len;
        if len < (*vec).cap && !(*vec).ptr.is_null() {
            (*vec).ptr.add(len).write(elem);
            (*vec).len = len + 1;
        }
    }
}

/// Finds the insertion index inside a `RawVecEntry` slice by matching either the localized heading
/// label captured right after Experience (`*(e as *const u32) == 3`, `SharedString` at `+8`) or
/// the `Log Out` row's click vtable pointer at `+click_offset`.
///
/// # Safety
/// `ptr` must point to `len` contiguous `stride`-byte `Entry` elements (`stride <= MAX_ENTRY`).
unsafe fn find_splice_index(
    ptr: *const u8,
    len: usize,
    stride: usize,
    rows: &Rows,
    target_label: Option<&str>,
) -> Option<usize> {
    if ptr.is_null() || len == 0 || stride == 0 {
        return None;
    }
    if let Some(wanted) = target_label.filter(|s| !s.is_empty()) {
        for i in 0..len {
            // SAFETY: `i < len` within the caller-verified `Entry` buffer.
            let e = unsafe { ptr.add(i * stride) };
            // SAFETY: Heading discriminant is a `u32` at `+0` (`3` = kind-1 category heading) and
            // its localized label is a `SharedString` at `+8`.
            let disc = unsafe { e.cast::<u32>().read_unaligned() };
            if disc == 3 {
                // SAFETY: Variant `3` stores a live `SharedString` at `e + 8` within the `stride`-byte entry.
                let lbl = unsafe { gpui::shared_string_to_str(e.add(8).cast()) };
                if lbl == Some(wanted) {
                    return Some(i);
                }
            }
        }
    }
    if rows.click_offset + std::mem::size_of::<usize>() <= stride {
        for i in 0..len {
            // SAFETY: `i < len` and `click_offset + 8 <= stride`.
            let vt = unsafe {
                ptr.add(i * stride + rows.click_offset)
                    .cast::<usize>()
                    .read_unaligned()
            };
            if vt == rows.click_vtable {
                return Some(i);
            }
        }
    }
    None
}

/// Splices `entries` into `vec` at `insert_idx` using `grow_one` (`RawVec<Entry>::grow_one`).
///
/// # Safety
/// `vec` must point to a valid mutable `RawVecEntry` of `stride`-byte elements and `grow_one` must
/// expand its buffer via the same allocator owning `vec.ptr`.
unsafe fn splice_entries_into(
    vec: *mut RawVecEntry,
    insert_idx: usize,
    entries: &[Scratch<MAX_ENTRY>],
    stride: usize,
    grow_one: EntryGrowOneFn,
) -> bool {
    if vec.is_null() || entries.is_empty() || stride == 0 || stride > MAX_ENTRY {
        return false;
    }
    // SAFETY: Caller guarantees `vec` is a valid mutable `RawVecEntry`.
    unsafe {
        let len = (*vec).len;
        if insert_idx > len || len > 512 {
            return false;
        }
        let needed = len + entries.len();
        for _ in 0..16 {
            if (*vec).cap >= needed {
                break;
            }
            let prev_cap = (*vec).cap;
            grow_one(vec);
            if (*vec).cap <= prev_cap {
                return false;
            }
        }
        if (*vec).cap < needed || (*vec).ptr.is_null() {
            return false;
        }
        let base = (*vec).ptr;
        let tail = len - insert_idx;
        if tail > 0 {
            ptr::copy(
                base.add(insert_idx * stride),
                base.add((insert_idx + entries.len()) * stride),
                tail * stride,
            );
        }
        for (k, item) in entries.iter().enumerate() {
            ptr::copy_nonoverlapping(item.as_ptr(), base.add((insert_idx + k) * stride), stride);
        }
        (*vec).len = needed;
        true
    }
}

/// Detour on Discord `2.0.101686+`'s `sidebar_entries` builder (7-arg `sret` ABI) when
/// `Vec<Entry>::push` was inlined into `sidebar_render`.
pub(super) unsafe extern "C" fn sidebar_entries_detour(
    sret: *mut c_void,
    a0: usize,
    a1: usize,
    entries1: *mut RawVecEntry,
    entries2: *mut RawVecEntry,
    window: *mut c_void,
    cx: *mut c_void,
) -> *mut c_void {
    let tramp = ORIG_SIDEBAR_ENTRIES.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    if IN_SIDEBAR.get() {
        let _ = std::panic::catch_unwind(|| {
            let Some(rows) = ROWS.get() else {
                return;
            };
            let Some(grow_one) = ENTRY_GROW_ONE.get().copied() else {
                return;
            };
            let stride = ENTRY_SIZE.load(Ordering::Acquire);
            if stride == 0 || stride > MAX_ENTRY {
                return;
            }
            let target_label = NEXT_CATEGORY_LABEL.with(|c| {
                let s = c.borrow().clone();
                (!s.is_empty()).then_some(s)
            });
            for vec_ptr in [entries1, entries2] {
                if vec_ptr.is_null() {
                    continue;
                }
                // SAFETY: `vec_ptr` is a live `Vec<Entry>` passed from `sidebar_render`.
                let (ptr, len) = unsafe { ((*vec_ptr).ptr, (*vec_ptr).len) };
                if len > 512 || (len > 0 && ptr.is_null()) {
                    continue;
                }
                // SAFETY: `ptr` holds `len` valid `stride`-byte `Entry` values.
                if let Some(idx) =
                    unsafe { find_splice_index(ptr, len, stride, rows, target_label.as_deref()) }
                {
                    let built = build_phencord_entries(rows);
                    // SAFETY: `vec_ptr` is mutable and backed by Discord's allocator via `grow_one`.
                    if unsafe { splice_entries_into(vec_ptr, idx, &built, stride, grow_one) } {
                        IN_SIDEBAR.set(false);
                        NEXT_CATEGORY_LABEL.with(|c| c.borrow_mut().clear());
                        break;
                    }
                }
            }
        });
    }
    // SAFETY: `ORIG_SIDEBAR_ENTRIES` was published by `attach_sret_into` before patching.
    let orig: SidebarEntriesFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(sret, a0, a1, entries1, entries2, window, cx) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_STRIDE: usize = 0xA8;

    unsafe extern "C" fn test_grow_one(vec: *mut RawVecEntry) {
        // SAFETY: Test-owned `RawVecEntry` using standard Rust `Vec<u8>` backing buffer.
        unsafe {
            let old_cap = (*vec).cap;
            let new_cap = if old_cap == 0 { 4 } else { old_cap * 2 };
            let layout = std::alloc::Layout::from_size_align(new_cap * TEST_STRIDE, 8).unwrap();
            let new_ptr = std::alloc::alloc_zeroed(layout);
            if old_cap > 0 && !(*vec).ptr.is_null() {
                ptr::copy_nonoverlapping((*vec).ptr, new_ptr, (*vec).len * TEST_STRIDE);
                let old_layout =
                    std::alloc::Layout::from_size_align(old_cap * TEST_STRIDE, 8).unwrap();
                std::alloc::dealloc((*vec).ptr, old_layout);
            }
            (*vec).cap = new_cap;
            (*vec).ptr = new_ptr;
        }
    }

    #[test]
    fn splice_entries_grows_and_preserves_order() {
        let mut raw = RawVecEntry {
            cap: 0,
            ptr: ptr::null_mut(),
            len: 0,
        };
        unsafe { test_grow_one(&raw mut raw) };
        for i in 0..3u32 {
            // SAFETY: `raw.cap == 4 >= 3`.
            unsafe {
                raw.ptr
                    .add(i as usize * TEST_STRIDE)
                    .cast::<u32>()
                    .write(100 + i);
            }
        }
        raw.len = 3;

        let mut inserted = Vec::new();
        for k in 0..8u32 {
            let mut s = Scratch::<MAX_ENTRY>::zeroed();
            s.put(0, 200 + k);
            inserted.push(s);
        }

        let ok = unsafe { splice_entries_into(&raw mut raw, 1, &inserted, TEST_STRIDE, test_grow_one) };
        assert!(ok);
        assert_eq!(raw.len, 11);
        assert!(raw.cap >= 11);

        let tags: Vec<u32> = (0..raw.len)
            .map(|i| unsafe { raw.ptr.add(i * TEST_STRIDE).cast::<u32>().read() })
            .collect();
        assert_eq!(tags, vec![100, 200, 201, 202, 203, 204, 205, 206, 207, 101, 102]);

        let layout = std::alloc::Layout::from_size_align(raw.cap * TEST_STRIDE, 8).unwrap();
        unsafe { std::alloc::dealloc(raw.ptr, layout) };
    }
}
