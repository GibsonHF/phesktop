//! Low-level Objective-C / AppKit FFI bindings, autorelease pool, colors, fonts, and text drawing.

use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr;

use super::layout::ToastRect;
use super::style::Color;

pub(super) type Id = *mut c_void;
pub(super) type Sel = *mut c_void;

pub(super) const NS_FONT_WEIGHT_REGULAR: f64 = 0.0;
pub(super) const NS_FONT_WEIGHT_MEDIUM: f64 = 0.23;
pub(super) const NS_FONT_WEIGHT_SEMIBOLD: f64 = 0.3;
pub(super) const NS_FONT_WEIGHT_BOLD: f64 = 0.4;

pub(super) const NS_TEXT_ALIGN_LEFT: usize = 0;
pub(super) const NS_TEXT_ALIGN_CENTER: usize = 1;
pub(super) const NS_TEXT_ALIGN_RIGHT: usize = 2;

pub(super) const NS_LINE_BREAK_WORD_WRAP: usize = 0;
pub(super) const NS_LINE_BREAK_TRUNCATE_TAIL: usize = 4;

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

impl CGRect {
    pub(super) const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            origin: CGPoint { x, y },
            size: CGSize { width, height },
        }
    }
}

impl From<ToastRect> for CGRect {
    fn from(r: ToastRect) -> Self {
        Self::new(r.x, r.y, r.width, r.height)
    }
}

impl From<CGRect> for ToastRect {
    fn from(r: CGRect) -> Self {
        Self {
            x: r.origin.x,
            y: r.origin.y,
            width: r.size.width,
            height: r.size.height,
        }
    }
}

#[repr(C)]
pub(super) struct ObjcSuper {
    pub(super) receiver: Id,
    pub(super) super_class: Id,
}

#[link(name = "AppKit", kind = "framework")]
#[link(name = "objc")]
extern "C" {
    pub(super) fn objc_getClass(name: *const c_char) -> Id;
    pub(super) fn sel_registerName(name: *const c_char) -> Sel;
    pub(super) fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra: usize) -> Id;
    pub(super) fn objc_registerClassPair(cls: Id);
    pub(super) fn class_addMethod(
        cls: Id,
        name: Sel,
        imp: *const c_void,
        types: *const c_char,
    ) -> i8;
    #[cfg(test)]
    pub(super) fn class_getMethodImplementation(cls: Id, name: Sel) -> *const c_void;
    pub(super) fn objc_msgSend();
    pub(super) fn objc_msgSendSuper();
    #[cfg(target_arch = "x86_64")]
    pub(super) fn objc_msgSend_stret();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    pub(super) static _dispatch_main_q: c_void;
    pub(super) fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
    pub(super) static NSFontAttributeName: Id;
    pub(super) static NSForegroundColorAttributeName: Id;
    pub(super) static NSParagraphStyleAttributeName: Id;
}

#[inline]
pub(super) unsafe fn sel(name: &CStr) -> Sel {
    // SAFETY: `name` is a NUL-terminated C string; `sel_registerName` is thread-safe.
    unsafe { sel_registerName(name.as_ptr()) }
}

#[inline]
pub(super) unsafe fn cls(name: &CStr) -> Id {
    // SAFETY: `name` is a NUL-terminated C string; returns null if class is absent.
    unsafe { objc_getClass(name.as_ptr()) }
}

#[inline]
pub(super) unsafe fn msg_send_rect(obj: Id, selector: Sel) -> CGRect {
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: Caller ensures `obj` responds to `selector` returning `CGRect` (4-f64 HFA).
        let f: unsafe extern "C" fn(Id, Sel) -> CGRect =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, selector) }
    }
    #[cfg(target_arch = "x86_64")]
    {
        let mut out = CGRect::default();
        // SAFETY: Caller ensures `obj` responds to `selector` returning 32-byte `CGRect` (`stret`).
        let f: unsafe extern "C" fn(*mut CGRect, Id, Sel) =
            unsafe { std::mem::transmute(objc_msgSend_stret as *const ()) };
        unsafe { f(&mut out, obj, selector) };
        out
    }
}

macro_rules! msg_send {
    ($obj:expr, $sel:expr => $ret:ty) => {{
        let f: unsafe extern "C" fn($crate::toast::macos_objc::Id, $crate::toast::macos_objc::Sel) -> $ret =
            std::mem::transmute($crate::toast::macos_objc::objc_msgSend as *const ());
        f($obj, $sel)
    }};
    ($obj:expr, $sel:expr; $(($arg:expr, $ty:ty)),+ => $ret:ty) => {{
        let f: unsafe extern "C" fn($crate::toast::macos_objc::Id, $crate::toast::macos_objc::Sel, $($ty),+) -> $ret =
            std::mem::transmute($crate::toast::macos_objc::objc_msgSend as *const ());
        f($obj, $sel, $($arg),+)
    }};
}
pub(super) use msg_send;

pub(super) struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    /// # Safety
    /// Must be dropped in LIFO order on the same thread that created it.
    #[inline]
    pub(super) unsafe fn new() -> Self {
        // SAFETY: Paired with `objc_autoreleasePoolPop` in `Drop` on the same thread.
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        // SAFETY: `self.0` was returned by `objc_autoreleasePoolPush` on this thread.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

pub(super) unsafe fn ns_str_from_str(s: &str) -> Id {
    let clean: String = s.chars().map(|c| if c == '\0' { ' ' } else { c }).collect();
    let Ok(cs) = CString::new(clean) else {
        return ptr::null_mut();
    };
    // SAFETY: `cs` is NUL-terminated UTF-8 inside an active autorelease pool.
    unsafe {
        let cls_str = cls(c"NSString");
        msg_send!(cls_str, sel(c"stringWithUTF8String:"); (cs.as_ptr(), *const c_char) => Id)
    }
}

pub(super) unsafe fn ns_color(c: Color) -> Id {
    // SAFETY: `NSColor` class factory invoked inside an active autorelease pool.
    unsafe {
        msg_send!(
            cls(c"NSColor"),
            sel(c"colorWithSRGBRed:green:blue:alpha:");
            (c.rf(), f64), (c.gf(), f64), (c.bf(), f64), (c.a, f64)
            => Id
        )
    }
}

pub(super) unsafe fn ns_font(size: f64, weight: f64) -> Id {
    // SAFETY: `NSFont` class factory invoked inside an active autorelease pool.
    unsafe {
        msg_send!(
            cls(c"NSFont"),
            sel(c"systemFontOfSize:weight:");
            (size, f64), (weight, f64)
            => Id
        )
    }
}

pub(super) unsafe fn text_attrs(
    size: f64,
    weight: f64,
    color: Color,
    align: usize,
    line_break: usize,
) -> Id {
    // SAFETY: Allocates autoreleased `NSMutableDictionary` + `NSMutableParagraphStyle` on main thread.
    unsafe {
        let dict: Id = msg_send!(cls(c"NSMutableDictionary"), sel(c"dictionaryWithCapacity:"); (3usize, usize) => Id);
        let font = ns_font(size, weight);
        let col = ns_color(color);
        let para_alloc: Id = msg_send!(cls(c"NSMutableParagraphStyle"), sel(c"alloc") => Id);
        let para: Id = msg_send!(para_alloc, sel(c"init") => Id);
        if !para.is_null() {
            msg_send!(para, sel(c"setAlignment:"); (align, usize) => ());
            msg_send!(para, sel(c"setLineBreakMode:"); (line_break, usize) => ());
            msg_send!(para, sel(c"setLineSpacing:"); (2.0f64, f64) => ());
            msg_send!(dict, sel(c"setObject:forKey:"); (para, Id), (NSParagraphStyleAttributeName, Id) => ());
            msg_send!(para, sel(c"release") => ());
        }
        if !font.is_null() {
            msg_send!(dict, sel(c"setObject:forKey:"); (font, Id), (NSFontAttributeName, Id) => ());
        }
        if !col.is_null() {
            msg_send!(dict, sel(c"setObject:forKey:"); (col, Id), (NSForegroundColorAttributeName, Id) => ());
        }
        dict
    }
}

pub(super) unsafe fn measure_text_size(text: &str, attrs: Id) -> CGSize {
    // SAFETY: `sizeWithAttributes:` returns 2-f64 `CGSize` in registers on both arm64 and x86_64.
    unsafe {
        let ns = ns_str_from_str(text);
        if ns.is_null() || attrs.is_null() {
            return CGSize::default();
        }
        msg_send!(ns, sel(c"sizeWithAttributes:"); (attrs, Id) => CGSize)
    }
}

pub(super) unsafe fn draw_text_in_rect(text: &str, rect: CGRect, attrs: Id) {
    if text.is_empty() {
        return;
    }
    // SAFETY: Caller runs inside an active AppKit drawing context and autorelease pool.
    unsafe {
        let ns = ns_str_from_str(text);
        if !ns.is_null() && !attrs.is_null() {
            msg_send!(ns, sel(c"drawInRect:withAttributes:"); (rect, CGRect), (attrs, Id) => ());
        }
    }
}
