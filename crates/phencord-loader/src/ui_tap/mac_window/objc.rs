//! A fake `NSApp` and libobjc weak-reference side table for `mac_window` tests.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr;

use super::Id;

thread_local! {
    /// Live `NSApp.windows` and the delegate of each.
    pub(super) static WINDOWS: RefCell<Vec<(Id, Id)>> = const { RefCell::new(Vec::new()) };
    /// Active weak slots keyed by slot address -> target object (zeroed on dealloc).
    pub(super) static WEAK_SLOTS: RefCell<HashMap<usize, Id>> = RefCell::new(HashMap::new());
    /// Strong retains not yet released, by window. Must always return to 0.
    pub(super) static RETAINED: RefCell<HashMap<usize, i32>> = RefCell::new(HashMap::new());
    /// When set, `init_weak` returns null for this window id (matching `objc_initWeakOrNil` when
    /// `!allowsWeakReference` or the object is deallocating).
    pub(super) static REFUSE_WEAK: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn windows() -> Vec<Id> {
    WINDOWS.with_borrow(|w| w.iter().map(|&(window, _)| window).collect())
}

pub(super) fn delegate(window: Id) -> Id {
    WINDOWS.with_borrow(|w| {
        w.iter()
            .find(|&&(candidate, _)| candidate == window)
            .map_or(ptr::null_mut(), |&(_, delegate)| delegate)
    })
}

pub(super) fn init_weak(location: *mut Id, window: Id) -> Id {
    if window.is_null() || REFUSE_WEAK.get() == window as usize {
        // SAFETY: test-only slot owned by `WeakSlot`.
        unsafe { *location = ptr::null_mut() };
        return ptr::null_mut();
    }
    // SAFETY: test-only slot owned by `WeakSlot`.
    unsafe { *location = window };
    WEAK_SLOTS.with_borrow_mut(|m| {
        m.insert(location as usize, window);
    });
    window
}

pub(super) fn load_weak_retained(location: *mut Id) -> Id {
    let target = WEAK_SLOTS.with_borrow(|m| m.get(&(location as usize)).copied().unwrap_or(ptr::null_mut()));
    if !target.is_null() {
        RETAINED.with_borrow_mut(|r| *r.entry(target as usize).or_default() += 1);
    }
    target
}

pub(super) fn destroy_weak(location: *mut Id) {
    // SAFETY: test-only slot owned by `WeakSlot`.
    unsafe { *location = ptr::null_mut() };
    let _ = WEAK_SLOTS.try_with(|m| {
        m.borrow_mut().remove(&(location as usize));
    });
}

pub(super) fn release(window: Id) {
    RETAINED.with_borrow_mut(|r| *r.entry(window as usize).or_default() -= 1);
}

/// Simulates Objective-C deallocation of `window`: removes it from `NSApp.windows` and zeroes
/// every weak slot pointing to it (just as `objc_destructInstance` clears the weak table).
pub(super) fn dealloc(window: Id) {
    WINDOWS.with_borrow_mut(|w| w.retain(|&(candidate, _)| candidate != window));
    WEAK_SLOTS.with_borrow_mut(|m| {
        for (&loc, target) in m.iter_mut() {
            if *target == window {
                *target = ptr::null_mut();
                // SAFETY: `loc` is a live `WeakSlot` address registered in `WEAK_SLOTS`.
                unsafe { *(loc as *mut Id) = ptr::null_mut() };
            }
        }
    });
}
