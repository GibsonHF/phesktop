//! macOS: whether the `gpui::Window` the UI tap last saw laid out still exists.
//!
//! GPUI makes each `NSWindow` it opens its own delegate (`MacWindow::open`), and `MacWindow::drop`,
//! which runs while its `gpui::Window` is dropped, sets that delegate to nil. A window being laid
//! out is alive, so its `NSWindow` is among those of `NSApp` that are their own delegate. Tracking
//! all of those with Objective-C **weak** references (`objc_initWeakOrNil` / `objc_loadWeakRetained` /
//! `objc_destroyWeak`) never extends any `NSWindow`'s lifetime (even while the tap is off): a
//! closed window deallocates normally (zeroing its weak slot so even address reuse cannot fool
//! [`alive`]), and a window whose `gpui::Window` was dropped clears its delegate to nil. Either
//! fails [`alive`], so the UI tap forgets `MAIN_WINDOW` and waits for the next `workspace` layout.
//!
//! `NSWindow` and `NSPanel` have supported ARC weak references since macOS 10.11 (AppKit itself
//! declares `NSWindow.parentWindow` and `NSWindow.delegate` as `weak`, and GPUI/Phencord target
//! macOS 13.0+). Using `objc_initWeakOrNil` ensures that even if an object refuses weak references
//! (`!allowsWeakReference`) or is deallocating, `libobjc` returns `nil` cleanly instead of calling
//! `_objc_fatal`, matching our fail-closed `if ok.is_null()` path. Every [`WeakSlot::new`] pairs
//! `objc_initWeakOrNil` 1-to-1 with `objc_destroyWeak` (immediately on null return, or in `Drop`),
//! and every non-null `objc_loadWeakRetained` in [`WeakSlot::is_live_gpui_window`] pairs 1-to-1
//! with an immediate `objc_release`.

use std::cell::{RefCell, UnsafeCell};
use std::ffi::c_void;
use std::ptr;

type Id = *mut c_void;

/// Heap-pinned Objective-C weak-reference slot.
///
/// `libobjc` indexes weak references by the memory address of the slot, so the `Id` must live at a
/// stable heap address (`Box<UnsafeCell<Id>>`) that never moves when `SEEN` reallocates.
struct WeakSlot(Box<UnsafeCell<Id>>);

impl WeakSlot {
    fn new(window: Id) -> Option<Self> {
        let slot = Box::new(UnsafeCell::new(ptr::null_mut()));
        let ok = objc::init_weak(slot.get(), window);
        if ok.is_null() {
            objc::destroy_weak(slot.get());
            return None;
        }
        Some(Self(slot))
    }

    /// Loads a temporary strong reference, checks that the window is still its own delegate, and
    /// releases that temporary reference immediately.
    fn is_live_gpui_window(&self) -> bool {
        let obj = objc::load_weak_retained(self.0.get());
        if obj.is_null() {
            return false;
        }
        let still_gpui = objc::delegate(obj) == obj;
        objc::release(obj);
        still_gpui
    }
}

impl Drop for WeakSlot {
    fn drop(&mut self) {
        objc::destroy_weak(self.0.get());
    }
}

thread_local! {
    /// GPUI's windows when the main window was seen, held weakly so closed windows free normally.
    static SEEN: RefCell<Vec<WeakSlot>> = const { RefCell::new(Vec::new()) };
}

/// On the UI thread, while a window of GPUI is laid out: weakly tracks GPUI's windows. Returns
/// whether at least one GPUI window was tracked (failing closed if any weak slot fails to init).
pub(super) fn remember() -> bool {
    forget();
    let mut tracked = Vec::new();
    for w in objc::windows()
        .into_iter()
        .filter(|&w| objc::delegate(w) == w)
    {
        let Some(slot) = WeakSlot::new(w) else {
            return false;
        };
        tracked.push(slot);
    }
    let ok = !tracked.is_empty();
    SEEN.set(tracked);
    ok
}

/// On the UI thread: whether none of the weakly tracked windows was closed or dropped since.
pub(super) fn alive() -> bool {
    SEEN.with_borrow(|seen| {
        !seen.is_empty() && seen.iter().all(WeakSlot::is_live_gpui_window)
    })
}

/// On the UI thread: destroys all tracked weak slots.
pub(super) fn forget() {
    SEEN.take();
}

#[cfg(not(test))]
mod objc {
    use std::ffi::{c_char, CStr};

    use super::Id;

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> Id;
        fn objc_msgSend();
        fn objc_initWeakOrNil(location: *mut Id, value: Id) -> Id;
        fn objc_loadWeakRetained(location: *mut Id) -> Id;
        fn objc_destroyWeak(location: *mut Id);
        fn objc_release(object: Id);
    }

    /// `[object selector]` for a selector without arguments that returns an object.
    fn send(object: Id, selector: &CStr) -> Id {
        if object.is_null() {
            return object;
        }
        // SAFETY: `object` is a live Objective-C object on the main thread and `selector` takes no
        // arguments and returns an object, matching the transmuted signature.
        unsafe {
            let f: unsafe extern "C" fn(Id, Id) -> Id =
                std::mem::transmute(objc_msgSend as *const ());
            f(object, sel_registerName(selector.as_ptr()))
        }
    }

    /// `NSApp.windows`.
    pub(super) fn windows() -> Vec<Id> {
        // SAFETY: looks up a class by its NUL-terminated name.
        let class = unsafe { objc_getClass(c"NSApplication".as_ptr()) };
        let list = send(send(class, c"sharedApplication"), c"windows");
        if list.is_null() {
            return Vec::new();
        }
        // SAFETY: `list` is an `NSArray`; `count` returns an `NSUInteger` and `objectAtIndex:`
        // takes one below it and returns the element.
        unsafe {
            let count: unsafe extern "C" fn(Id, Id) -> usize =
                std::mem::transmute(objc_msgSend as *const ());
            let at: unsafe extern "C" fn(Id, Id, usize) -> Id =
                std::mem::transmute(objc_msgSend as *const ());
            let n = count(list, sel_registerName(c"count".as_ptr()));
            let sel = sel_registerName(c"objectAtIndex:".as_ptr());
            (0..n).map(|i| at(list, sel, i)).collect()
        }
    }

    pub(super) fn delegate(window: Id) -> Id {
        send(window, c"delegate")
    }

    pub(super) fn init_weak(location: *mut Id, window: Id) -> Id {
        // SAFETY: `location` is a heap-pinned `Box<UnsafeCell<Id>>` initialized to null and
        // `window` came from `NSApp.windows` on the main thread; `objc_initWeakOrNil` returns
        // null cleanly (without aborting) if `window` refuses weak references or is deallocating.
        unsafe { objc_initWeakOrNil(location, window) }
    }

    pub(super) fn load_weak_retained(location: *mut Id) -> Id {
        // SAFETY: `location` was registered by `objc_initWeakOrNil` and has not been destroyed yet.
        unsafe { objc_loadWeakRetained(location) }
    }

    pub(super) fn destroy_weak(location: *mut Id) {
        // SAFETY: `location` is a valid weak slot initialized by `objc_initWeakOrNil` or null.
        unsafe { objc_destroyWeak(location) };
    }

    pub(super) fn release(window: Id) {
        // SAFETY: balances the +1 retain returned by `objc_loadWeakRetained`.
        unsafe { objc_release(window) };
    }
}

#[cfg(test)]
mod objc;

#[cfg(test)]
mod tests;
