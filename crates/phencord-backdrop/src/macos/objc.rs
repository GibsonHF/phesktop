use std::ffi::{c_char, c_void, CStr};
use std::ptr;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct CGPoint {
    pub(super) x: f64,
    pub(super) y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct CGSize {
    pub(super) width: f64,
    pub(super) height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct CGRect {
    pub(super) origin: CGPoint,
    pub(super) size: CGSize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct MTLOrigin {
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) z: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct MTLSize {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) depth: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct MTLRegion {
    pub(super) origin: MTLOrigin,
    pub(super) size: MTLSize,
}

pub(super) type Id = *mut c_void;
pub(super) type Sel = *mut c_void;

extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    pub(super) fn objc_msgSend();
    #[cfg(target_arch = "x86_64")]
    fn objc_msgSend_stret();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    pub(super) fn MTLCreateSystemDefaultDevice() -> Id;
    pub(super) static _dispatch_main_q: c_void;
    pub(super) fn dispatch_sync_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

#[inline]
pub(super) unsafe fn sel(name: &CStr) -> Sel {
    // SAFETY: `name` is a valid NUL-terminated C string; `sel_registerName` is thread-safe.
    unsafe { sel_registerName(name.as_ptr()) }
}

#[inline]
pub(super) unsafe fn cls(name: &CStr) -> Id {
    // SAFETY: `name` is a valid NUL-terminated C string; returns null if class is absent.
    unsafe { objc_getClass(name.as_ptr()) }
}

#[inline]
pub(super) unsafe fn msg_send_rect(obj: Id, selector: Sel) -> CGRect {
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: Caller ensures `obj` responds to `selector` returning `CGRect` (direct return on arm64).
        let f: unsafe extern "C" fn(Id, Sel) -> CGRect =
            std::mem::transmute(objc_msgSend as *const ());
        f(obj, selector)
    }
    #[cfg(target_arch = "x86_64")]
    {
        let mut out = CGRect::default();
        // SAFETY: Caller ensures `obj` responds to `selector` returning 32-byte `CGRect` (`stret` on x86_64).
        let f: unsafe extern "C" fn(*mut CGRect, Id, Sel) =
            std::mem::transmute(objc_msgSend_stret as *const ());
        f(&mut out, obj, selector);
        out
    }
}

macro_rules! msg_send {
    ($obj:expr, $sel:expr => $ret:ty) => {{
        let f: unsafe extern "C" fn(
            crate::macos::objc::Id,
            crate::macos::objc::Sel,
        ) -> $ret = std::mem::transmute(crate::macos::objc::objc_msgSend as *const ());
        f($obj, $sel)
    }};
    ($obj:expr, $sel:expr; $(($arg:expr, $ty:ty)),+ => $ret:ty) => {{
        let f: unsafe extern "C" fn(
            crate::macos::objc::Id,
            crate::macos::objc::Sel,
            $($ty),+
        ) -> $ret = std::mem::transmute(crate::macos::objc::objc_msgSend as *const ());
        f($obj, $sel, $($arg),+)
    }};
}

pub(super) struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    #[inline]
    pub(super) unsafe fn new() -> Self {
        // SAFETY: Paired with `objc_autoreleasePoolPop` in `Drop` on the same thread (LIFO stack).
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        // SAFETY: `self.0` is the token returned by `objc_autoreleasePoolPush` on this thread.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

/// Owns a +1 Objective-C object reference (`alloc`/`new`/`retain`/`Create`) and releases it on drop.
pub(super) struct OwnedId(pub(super) Id);

impl OwnedId {
    #[inline]
    pub(super) fn get(&self) -> Id {
        self.0
    }

    #[inline]
    pub(super) fn is_null(&self) -> bool {
        self.0.is_null()
    }

    #[inline]
    pub(super) fn into_raw(mut self) -> Id {
        let ptr = self.0;
        self.0 = ptr::null_mut();
        ptr
    }
}

impl Drop for OwnedId {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `OwnedId` owns a +1 retained ObjC object reference; released exactly once here.
            unsafe { msg_send!(self.0, sel(c"release") => ()) };
            self.0 = ptr::null_mut();
        }
    }
}
