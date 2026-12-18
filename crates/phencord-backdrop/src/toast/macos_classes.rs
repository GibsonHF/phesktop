//! Custom Objective-C class registration (`PhencordToastView`, `PhencordToastAnimTarget`),
//! screen visible-frame fallback, and test-only offscreen 2x Retina PNG capture.

use std::ffi::{c_void, CStr};
use std::ptr;
use std::sync::OnceLock;

use super::layout::ToastRect;
#[cfg(test)]
use super::macos_objc::{ns_str_from_str, CGSize};
use super::macos_objc::{
    class_addMethod, cls, msg_send, msg_send_rect, objc_allocateClassPair, objc_msgSendSuper,
    objc_registerClassPair, sel, AutoreleasePool, CGRect, Id, ObjcSuper, Sel,
};

/// `NSTrackingMouseEnteredAndExited | NSTrackingMouseMoved | NSTrackingActiveAlways | NSTrackingInVisibleRect`.
const TRACKING_OPTS: usize = 0x01 | 0x02 | 0x80 | 0x200;

#[cfg(target_arch = "aarch64")]
const BOOL_RET_EVENT_TYPES: &CStr = c"B@:@";
#[cfg(not(target_arch = "aarch64"))]
const BOOL_RET_EVENT_TYPES: &CStr = c"c@:@";

#[cfg(target_arch = "aarch64")]
const BOOL_RET_VOID_TYPES: &CStr = c"B@:";
#[cfg(not(target_arch = "aarch64"))]
const BOOL_RET_VOID_TYPES: &CStr = c"c@:";

/// Queries the visible frame of `NSScreen.mainScreen`, falling back to `NSScreen.screens.firstObject`.
///
/// # Safety
/// Must be called on the main queue inside an active `AutoreleasePool`.
pub(super) unsafe fn fallback_screen_visible_frame() -> Option<ToastRect> {
    // SAFETY: `NSScreen` class methods are invoked on the main queue inside an autorelease pool.
    unsafe {
        let screen_cls = cls(c"NSScreen");
        if screen_cls.is_null() {
            return None;
        }
        let mut screen: Id = msg_send!(screen_cls, sel(c"mainScreen") => Id);
        if screen.is_null() {
            let screens: Id = msg_send!(screen_cls, sel(c"screens") => Id);
            if !screens.is_null() {
                screen = msg_send!(screens, sel(c"firstObject") => Id);
            }
        }
        if screen.is_null() {
            return None;
        }
        let rect: ToastRect = msg_send_rect(screen, sel(c"visibleFrame")).into();
        rect.is_valid().then_some(rect)
    }
}

extern "C" fn accepts_first_mouse(_this: Id, _cmd: Sel, _event: Id) -> i8 {
    1
}

extern "C" fn is_flipped(_this: Id, _cmd: Sel) -> i8 {
    1
}

extern "C" fn update_tracking_areas(this: Id, cmd: Sel) {
    // SAFETY: Calls `[super updateTrackingAreas]` then attaches an `NSTrackingArea` covering `this`.
    unsafe {
        let _pool = AutoreleasePool::new();
        if this.is_null() {
            return;
        }
        let ns_view_cls = cls(c"NSView");
        if !ns_view_cls.is_null() {
            let sup = ObjcSuper {
                receiver: this,
                super_class: ns_view_cls,
            };
            let f: unsafe extern "C" fn(*const ObjcSuper, Sel) =
                std::mem::transmute(objc_msgSendSuper as *const ());
            f(&sup, cmd);
        }
        let areas: Id = msg_send!(this, sel(c"trackingAreas") => Id);
        if !areas.is_null() {
            let count: usize = msg_send!(areas, sel(c"count") => usize);
            for i in 0..count {
                let area: Id = msg_send!(areas, sel(c"objectAtIndex:"); (i, usize) => Id);
                if !area.is_null() {
                    msg_send!(this, sel(c"removeTrackingArea:"); (area, Id) => ());
                }
            }
        }
        let ta_cls = cls(c"NSTrackingArea");
        if ta_cls.is_null() {
            return;
        }
        let alloc: Id = msg_send!(ta_cls, sel(c"alloc") => Id);
        if alloc.is_null() {
            return;
        }
        let area: Id = msg_send!(
            alloc,
            sel(c"initWithRect:options:owner:userInfo:");
            (CGRect::default(), CGRect),
            (TRACKING_OPTS, usize),
            (this, Id),
            (ptr::null_mut(), Id)
            => Id
        );
        if !area.is_null() {
            msg_send!(this, sel(c"addTrackingArea:"); (area, Id) => ());
            msg_send!(area, sel(c"release") => ());
        }
    }
}

pub(super) struct ViewCallbacks {
    pub(super) draw_rect: extern "C" fn(Id, Sel, CGRect),
    pub(super) mouse_down: extern "C" fn(Id, Sel, Id),
    pub(super) mouse_moved: extern "C" fn(Id, Sel, Id),
    pub(super) mouse_exited: extern "C" fn(Id, Sel, Id),
}

static TOAST_VIEW_CLASS: OnceLock<usize> = OnceLock::new();
static ANIM_TARGET_OBJ: OnceLock<usize> = OnceLock::new();

/// Registers (once) our custom flipped `NSView` subclass (`PhencordToastView`) handling
/// drawing, first-click acceptance, and mouse hover/exit events.
///
/// # Safety
/// Must be called on the main thread.
pub(super) unsafe fn toast_view_class(cbs: ViewCallbacks) -> Id {
    let raw = *TOAST_VIEW_CLASS.get_or_init(|| {
        // SAFETY: Registers `PhencordToastView : NSView` once with valid ObjC type encodings.
        unsafe {
            let existing = cls(c"PhencordToastView");
            if !existing.is_null() {
                return existing as usize;
            }
            let super_cls = cls(c"NSView");
            if super_cls.is_null() {
                return 0;
            }
            let pair = objc_allocateClassPair(super_cls, c"PhencordToastView".as_ptr(), 0);
            if pair.is_null() {
                return 0;
            }
            let _ = class_addMethod(
                pair,
                sel(c"isFlipped"),
                is_flipped as *const c_void,
                BOOL_RET_VOID_TYPES.as_ptr(),
            );
            let _ = class_addMethod(
                pair,
                sel(c"acceptsFirstMouse:"),
                accepts_first_mouse as *const c_void,
                BOOL_RET_EVENT_TYPES.as_ptr(),
            );
            let _ = class_addMethod(
                pair,
                sel(c"drawRect:"),
                cbs.draw_rect as *const c_void,
                c"v@:{CGRect={CGPoint=dd}{CGSize=dd}}".as_ptr(),
            );
            let _ = class_addMethod(
                pair,
                sel(c"mouseDown:"),
                cbs.mouse_down as *const c_void,
                c"v@:@".as_ptr(),
            );
            let _ = class_addMethod(
                pair,
                sel(c"mouseMoved:"),
                cbs.mouse_moved as *const c_void,
                c"v@:@".as_ptr(),
            );
            let _ = class_addMethod(
                pair,
                sel(c"mouseExited:"),
                cbs.mouse_exited as *const c_void,
                c"v@:@".as_ptr(),
            );
            let _ = class_addMethod(
                pair,
                sel(c"updateTrackingAreas"),
                update_tracking_areas as *const c_void,
                c"v@:".as_ptr(),
            );
            objc_registerClassPair(pair);
            pair as usize
        }
    });
    if raw == 0 {
        ptr::null_mut()
    } else {
        raw as Id
    }
}

/// Returns a permanent singleton `NSObject` subclass instance receiving `tick:` from `NSTimer`.
///
/// # Safety
/// Must be called on the main thread.
pub(super) unsafe fn anim_timer_target(tick_imp: extern "C" fn(Id, Sel, Id)) -> Id {
    let raw = *ANIM_TARGET_OBJ.get_or_init(|| {
        // SAFETY: Registers `PhencordToastAnimTarget : NSObject` once and creates a single retained instance.
        unsafe {
            let mut target_cls = cls(c"PhencordToastAnimTarget");
            if target_cls.is_null() {
                let super_cls = cls(c"NSObject");
                if super_cls.is_null() {
                    return 0;
                }
                let pair =
                    objc_allocateClassPair(super_cls, c"PhencordToastAnimTarget".as_ptr(), 0);
                if pair.is_null() {
                    return 0;
                }
                let _ = class_addMethod(
                    pair,
                    sel(c"tick:"),
                    tick_imp as *const c_void,
                    c"v@:@".as_ptr(),
                );
                objc_registerClassPair(pair);
                target_cls = pair;
            }
            let alloc: Id = msg_send!(target_cls, sel(c"alloc") => Id);
            if alloc.is_null() {
                return 0;
            }
            let inst: Id = msg_send!(alloc, sel(c"init") => Id);
            inst as usize
        }
    });
    if raw == 0 {
        ptr::null_mut()
    } else {
        raw as Id
    }
}

/// Renders an offscreen `NSView` into a 2x Retina PNG without opening any window on screen.
#[cfg(test)]
pub(super) unsafe fn render_view_to_retina_png(view: Id, width: f64, height: f64) -> Option<Vec<u8>> {
    // SAFETY: Invoked in macOS unit tests inside an active autorelease pool on a live `NSView`.
    unsafe {
        let px_w = (width * 2.0).round() as isize;
        let px_h = (height * 2.0).round() as isize;
        let cs_name = ns_str_from_str("NSCalibratedRGBColorSpace");
        let rep_cls = cls(c"NSBitmapImageRep");
        let alloc: Id = msg_send!(rep_cls, sel(c"alloc") => Id);
        let rep: Id = msg_send!(
            alloc,
            sel(c"initWithBitmapDataPlanes:pixelsWide:pixelsHigh:bitsPerSample:samplesPerPixel:hasAlpha:isPlanar:colorSpaceName:bytesPerRow:bitsPerPixel:");
            (ptr::null_mut(), *mut *mut u8),
            (px_w, isize),
            (px_h, isize),
            (8isize, isize),
            (4isize, isize),
            (1i8, i8),
            (0i8, i8),
            (cs_name, Id),
            (0isize, isize),
            (0isize, isize)
            => Id
        );
        if rep.is_null() {
            return None;
        }
        msg_send!(rep, sel(c"setSize:"); (CGSize { width, height }, CGSize) => ());
        let bounds = CGRect::new(0.0, 0.0, width, height);
        msg_send!(
            view,
            sel(c"cacheDisplayInRect:toBitmapImageRep:");
            (bounds, CGRect),
            (rep, Id)
            => ()
        );
        let empty_dict: Id = msg_send!(cls(c"NSDictionary"), sel(c"dictionary") => Id);
        let data: Id = msg_send!(
            rep,
            sel(c"representationUsingType:properties:");
            (4usize, usize),
            (empty_dict, Id)
            => Id
        );
        let result = if !data.is_null() {
            let len: usize = msg_send!(data, sel(c"length") => usize);
            let ptr_bytes: *const u8 = msg_send!(data, sel(c"bytes") => *const u8);
            if len > 0 && !ptr_bytes.is_null() {
                Some(std::slice::from_raw_parts(ptr_bytes, len).to_vec())
            } else {
                None
            }
        } else {
            None
        };
        msg_send!(rep, sel(c"release") => ());
        result
    }
}
