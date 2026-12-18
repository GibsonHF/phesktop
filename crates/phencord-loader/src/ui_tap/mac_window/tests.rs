//! `remember` / `alive` / `forget` against the fake `NSApp` and libobjc weak table.

use std::ptr;

use super::objc::{dealloc, REFUSE_WEAK, RETAINED, WEAK_SLOTS, WINDOWS};
use super::{alive, forget, remember, Id, SEEN};

fn id(n: usize) -> Id {
    n as Id
}

/// A fresh fake `NSApp` with `windows` (window, delegate) and nothing tracked or retained.
fn app(windows: &[(usize, usize)]) {
    SEEN.take();
    WEAK_SLOTS.with_borrow_mut(std::collections::HashMap::clear);
    RETAINED.with_borrow_mut(std::collections::HashMap::clear);
    REFUSE_WEAK.set(0);
    WINDOWS.set(windows.iter().map(|&(w, d)| (id(w), id(d))).collect());
}

fn set_delegate(window: usize, delegate: Id) {
    WINDOWS.with_borrow_mut(|w| {
        for entry in w.iter_mut().filter(|e| e.0 == id(window)) {
            entry.1 = delegate;
        }
    });
}

fn retains(window: usize) -> i32 {
    RETAINED.with_borrow(|r| r.get(&window).copied().unwrap_or(0))
}

fn weak_slots() -> usize {
    WEAK_SLOTS.with_borrow(std::collections::HashMap::len)
}

#[test]
fn only_windows_that_are_their_own_delegate_count_and_hold_no_retains() {
    // A GPUI window, one without delegate and one with another delegate.
    app(&[(1, 1), (2, 0), (3, 9)]);
    assert!(remember());
    assert_eq!(weak_slots(), 1, "only the GPUI window is weakly tracked");
    assert_eq!(
        (retains(1), retains(2), retains(3)),
        (0, 0, 0),
        "weak tracking never retains any NSWindow"
    );
    assert!(alive());
    assert_eq!(
        retains(1),
        0,
        "temporary loadWeakRetained ref is released immediately"
    );
    // Only the GPUI window decides.
    set_delegate(3, ptr::null_mut());
    assert!(alive());
    forget();
    assert_eq!(weak_slots(), 0);
}

#[test]
fn a_gpui_window_dropped_since_fails_the_check() {
    app(&[(1, 1), (2, 2)]);
    assert!(remember());
    assert_eq!(weak_slots(), 2);
    set_delegate(2, ptr::null_mut());
    assert!(!alive());
    assert_eq!((retains(1), retains(2)), (0, 0));
    forget();
    assert_eq!(weak_slots(), 0);
}

#[test]
fn a_window_deallocated_while_tap_is_off_is_not_retained_and_fails_alive_even_on_address_reuse() {
    app(&[(1, 1), (2, 2)]);
    assert!(remember());
    assert_eq!((retains(1), retains(2)), (0, 0));

    // Popout window 2 closes and deallocates (e.g. while UI tap is off).
    dealloc(id(2));
    assert!(!alive(), "deallocated window zeroes its weak slot");

    // Even if AppKit allocates a new NSWindow at the exact same address, the old slot stays nil.
    WINDOWS.with_borrow_mut(|w| w.push((id(2), id(2))));
    assert!(!alive(), "address reuse must not fool a zeroed weak slot");
    assert_eq!((retains(1), retains(2)), (0, 0));
    forget();
    assert_eq!(weak_slots(), 0);
}

#[test]
fn nothing_remembered_proves_nothing() {
    app(&[(2, 0)]);
    assert!(!alive(), "before remembering");
    assert!(!remember(), "no GPUI window");
    assert!(!alive(), "no GPUI window");
    assert_eq!(weak_slots(), 0);
    forget();
}

#[test]
fn remembered_weak_slots_are_destroyed_cleanly_on_re_remember_and_forget() {
    app(&[(1, 1)]);
    assert!(remember());
    assert_eq!(weak_slots(), 1);
    assert!(remember());
    assert_eq!(weak_slots(), 1, "earlier weak slots are destroyed first");
    forget();
    forget();
    assert_eq!(weak_slots(), 0);
    assert_eq!(retains(1), 0);
    assert!(!alive(), "forgotten");
}

#[test]
fn refused_weak_reference_fails_closed() {
    app(&[(1, 1), (2, 2)]);
    REFUSE_WEAK.set(2);
    assert!(!remember(), "partial tracking must fail closed");
    assert!(!alive());
    assert_eq!(weak_slots(), 0, "earlier slot cleaned up on drop");
}
