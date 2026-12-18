/// Windows double-click time of the user, for `VoiceChatDoubleClick`.
#[cfg(target_os = "windows")]
pub(super) fn os_double_click_ms() -> Option<u64> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetDoubleClickTime() -> u32;
    }
    // SAFETY: `GetDoubleClickTime` takes no arguments and only reads a user setting.
    let ms = unsafe { GetDoubleClickTime() };
    (ms > 0).then_some(u64::from(ms))
}

/// Converts a system double-click interval in seconds into whole positive milliseconds.
#[cfg(any(target_os = "macos", test))]
fn double_click_secs_to_ms(secs: f64) -> Option<u64> {
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    let ms = (secs * 1000.0).round();
    if !ms.is_finite() || ms < 1.0 {
        return None;
    }
    Some(ms.min(f64::from(u32::MAX)) as u64)
}

#[cfg(target_os = "macos")]
fn nsevent_double_click_interval_secs() -> Option<f64> {
    use std::ffi::{c_char, c_void};

    #[link(name = "AppKit", kind = "framework")]
    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }

    // SAFETY: Queries `+[NSEvent doubleClickInterval]` (`f64` seconds via `objc_msgSend` on
    // arm64 and x86_64) inside a scoped autorelease pool.
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let cls = objc_getClass(c"NSEvent".as_ptr());
        let secs = if cls.is_null() {
            None
        } else {
            let sel = sel_registerName(c"doubleClickInterval".as_ptr());
            let msg: unsafe extern "C" fn(*mut c_void, *mut c_void) -> f64 =
                std::mem::transmute(objc_msgSend as *const ());
            Some(msg(cls, sel))
        };
        objc_autoreleasePoolPop(pool);
        secs
    }
}

/// macOS double-click time of the user (`+[NSEvent doubleClickInterval]`), for
/// `VoiceChatDoubleClick`.
#[cfg(target_os = "macos")]
pub(super) fn os_double_click_ms() -> Option<u64> {
    nsevent_double_click_interval_secs().and_then(double_click_secs_to_ms)
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub(super) fn os_double_click_ms() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_click_secs_to_ms_validates_and_rounds() {
        assert_eq!(double_click_secs_to_ms(0.0), None);
        assert_eq!(double_click_secs_to_ms(-0.0), None);
        assert_eq!(double_click_secs_to_ms(-0.5), None);
        assert_eq!(double_click_secs_to_ms(f64::NAN), None);
        assert_eq!(double_click_secs_to_ms(f64::INFINITY), None);
        assert_eq!(double_click_secs_to_ms(f64::NEG_INFINITY), None);
        assert_eq!(double_click_secs_to_ms(1e308), None);
        assert_eq!(double_click_secs_to_ms(0.0001), None);
        assert_eq!(double_click_secs_to_ms(0.25), Some(250));
        assert_eq!(double_click_secs_to_ms(0.5), Some(500));
        assert_eq!(double_click_secs_to_ms(0.4996), Some(500));
        assert_eq!(double_click_secs_to_ms(1.2345), Some(1235));
        assert_eq!(double_click_secs_to_ms(1e10), Some(u64::from(u32::MAX)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_os_double_click_ms_returns_sane_system_interval() {
        let secs = nsevent_double_click_interval_secs().expect("NSEvent class should exist");
        assert!(secs.is_finite() && secs > 0.0, "unexpected secs: {secs}");
        let ms = os_double_click_ms().expect("macOS doubleClickInterval should convert to ms");
        assert!(
            (100..=5000).contains(&ms),
            "expected macOS double-click interval in 100..=5000 ms, got {ms}"
        );
        assert_eq!(Some(ms), double_click_secs_to_ms(secs));
    }
}
