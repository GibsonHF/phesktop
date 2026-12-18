use std::sync::{MutexGuard, PoisonError};

use super::*;

const MOD_CAPS: u64 = 1 << 16;
const MOD_SHIFT: u64 = 1 << 17;
const MOD_FN: u64 = 1 << 23;

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

struct TestAutoreleasePool(*mut c_void);

impl TestAutoreleasePool {
    /// Pushes a thread-local autorelease pool for test-created AppKit objects.
    ///
    /// # Safety
    /// Must be dropped in strict LIFO order on the thread that created it.
    unsafe fn new() -> Self {
        // SAFETY: Paired with `objc_autoreleasePoolPop` in `Drop` on this thread.
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for TestAutoreleasePool {
    fn drop(&mut self) {
        // SAFETY: `self.0` is the pool token pushed by `objc_autoreleasePoolPush` on this thread.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSPoint {
    x: f64,
    y: f64,
}

unsafe fn make_key_event(
    mods: u64,
    chars: &str,
    chars_ignoring_mods: &str,
    key_code: u16,
) -> *mut c_void {
    // SAFETY: Constructs a headless AppKit `NSEvent` inside the caller's autorelease pool.
    unsafe {
        let cls = objc_getClass(c"NSEvent".as_ptr());
        assert!(!cls.is_null());
        let c1 = rust_to_nsstring(chars);
        let c2 = rust_to_nsstring(chars_ignoring_mods);
        assert!(!c1.is_null() && !c2.is_null());
        let f: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            u64,
            NSPoint,
            u64,
            f64,
            isize,
            *mut c_void,
            *mut c_void,
            *mut c_void,
            u8,
            u16,
        ) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
        let ev = f(
            cls,
            sel(c"keyEventWithType:location:modifierFlags:timestamp:windowNumber:context:characters:charactersIgnoringModifiers:isARepeat:keyCode:"),
            NSEVENT_TYPE_KEY_DOWN,
            NSPoint { x: 0.0, y: 0.0 },
            mods,
            0.0,
            0,
            ptr::null_mut(),
            c1,
            c2,
            0,
            key_code,
        );
        assert!(!ev.is_null());
        ev
    }
}

struct NoF1TestEnv {
    _input: MutexGuard<'static, ()>,
    _theme: MutexGuard<'static, ()>,
}

impl NoF1TestEnv {
    fn acquire() -> Self {
        Self {
            _input: crate::native_input::INPUT_TEST_LOCK
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            _theme: crate::plugins::api::THEME_TEST_LOCK
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        }
    }
}

impl Drop for NoF1TestEnv {
    fn drop(&mut self) {
        let mut cfg = phencord_common::PhencordConfig::default();
        cfg.fake_nitro.enabled = false;
        crate::plugins::apply_config(&cfg);
        crate::plugins::reset_for_tests();
    }
}

#[test]
fn edit_shortcut_matches_ascii_and_azerty_dvorak_layouts() {
    // US QWERTY (lower and upper case).
    assert_eq!(map_edit_shortcut(Some("a"), 0), Some(EditShortcut::SelectAll));
    assert_eq!(map_edit_shortcut(Some("A"), 0), Some(EditShortcut::SelectAll));
    assert_eq!(map_edit_shortcut(Some("x"), 7), Some(EditShortcut::Cut));
    assert_eq!(map_edit_shortcut(Some("X"), 7), Some(EditShortcut::Cut));
    assert_eq!(map_edit_shortcut(Some("c"), 8), Some(EditShortcut::Copy));
    assert_eq!(map_edit_shortcut(Some("C"), 8), Some(EditShortcut::Copy));
    assert_eq!(map_edit_shortcut(Some("v"), 9), Some(EditShortcut::Paste));
    assert_eq!(map_edit_shortcut(Some("V"), 9), Some(EditShortcut::Paste));

    // AZERTY: 'a' is on keyCode 12 (physical Q), while keyCode 0 (physical A) is 'q'.
    assert_eq!(map_edit_shortcut(Some("a"), 12), Some(EditShortcut::SelectAll));
    assert_eq!(map_edit_shortcut(Some("q"), 0), None);

    // Dvorak: c/x/v sit on keyCodes 34/11/47, while ANSI 7/8/9 produce q/j/k.
    assert_eq!(map_edit_shortcut(Some("c"), 34), Some(EditShortcut::Copy));
    assert_eq!(map_edit_shortcut(Some("x"), 11), Some(EditShortcut::Cut));
    assert_eq!(map_edit_shortcut(Some("v"), 47), Some(EditShortcut::Paste));
    assert_eq!(map_edit_shortcut(Some("q"), 7), None);
    assert_eq!(map_edit_shortcut(Some("j"), 8), None);
    assert_eq!(map_edit_shortcut(Some("k"), 9), None);
}

#[test]
fn edit_shortcut_falls_back_to_ansi_keycode_for_non_latin_and_empty() {
    // Cyrillic layout: non-ASCII characters fall back to physical ANSI keyCodes.
    assert_eq!(map_edit_shortcut(Some("ф"), 0), Some(EditShortcut::SelectAll));
    assert_eq!(map_edit_shortcut(Some("Ф"), 0), Some(EditShortcut::SelectAll));
    assert_eq!(map_edit_shortcut(Some("ч"), 7), Some(EditShortcut::Cut));
    assert_eq!(map_edit_shortcut(Some("с"), 8), Some(EditShortcut::Copy));
    assert_eq!(map_edit_shortcut(Some("м"), 9), Some(EditShortcut::Paste));
    assert_eq!(map_edit_shortcut(Some("й"), 12), None);

    // Empty or missing charactersIgnoringModifiers fall back to physical ANSI keyCodes.
    assert_eq!(map_edit_shortcut(Some(""), 0), Some(EditShortcut::SelectAll));
    assert_eq!(map_edit_shortcut(None, 7), Some(EditShortcut::Cut));
    assert_eq!(map_edit_shortcut(Some(""), 8), Some(EditShortcut::Copy));
    assert_eq!(map_edit_shortcut(None, 9), Some(EditShortcut::Paste));
    assert_eq!(map_edit_shortcut(None, 12), None);

    // Fallback must NOT trigger when an ASCII character was already resolved.
    assert_eq!(map_edit_shortcut(Some("q"), 0), None);
    assert_eq!(map_edit_shortcut(Some("j"), 8), None);
}

#[test]
fn no_f1_gates_on_cmd_ctrl_opt_modifiers() {
    assert!(should_suppress_f1(KEY_CODE_F1, 0, true));
    assert!(should_suppress_f1(KEY_CODE_F1, MOD_FN, true));
    assert!(should_suppress_f1(KEY_CODE_F1, MOD_SHIFT | MOD_FN, true));
    assert!(should_suppress_f1(KEY_CODE_F1, MOD_CAPS | MOD_FN, true));

    assert!(!should_suppress_f1(KEY_CODE_F1, MOD_CMD, true));
    assert!(!should_suppress_f1(KEY_CODE_F1, MOD_CMD | MOD_FN, true));
    assert!(!should_suppress_f1(KEY_CODE_F1, MOD_OPT, true));
    assert!(!should_suppress_f1(KEY_CODE_F1, MOD_OPT | MOD_FN, true));
    assert!(!should_suppress_f1(KEY_CODE_F1, MOD_CTRL, true));
    assert!(!should_suppress_f1(KEY_CODE_F1, MOD_CTRL | MOD_FN, true));

    assert!(!should_suppress_f1(KEY_CODE_F1, 0, false));
    assert!(!should_suppress_f1(53, 0, true));
    assert!(!should_suppress_f1(0, 0, true));
}

#[test]
fn key_down_monitor_no_f1_respects_real_nsevent_modifiers() {
    let _env = NoF1TestEnv::acquire();
    let mut cfg = phencord_common::PhencordConfig::default();
    cfg.fake_nitro.enabled = false;
    cfg.plugins.insert("noF1".to_owned(), true);
    crate::plugins::init_at_boot(&cfg);
    crate::plugins::apply_config(&cfg);

    // SAFETY: Pool lives in this stack frame and drops in LIFO order on this thread.
    let _pool = unsafe { TestAutoreleasePool::new() };
    // SAFETY: Headless `NSEvent` objects created inside `_pool`; passed to monitor callback.
    unsafe {
        let ev_bare = make_key_event(MOD_FN, "\u{F704}", "\u{F704}", KEY_CODE_F1);
        assert!(key_down_monitor_invoke(ptr::null(), ev_bare).is_null());

        let ev_shift = make_key_event(MOD_SHIFT | MOD_FN, "\u{F704}", "\u{F704}", KEY_CODE_F1);
        assert!(key_down_monitor_invoke(ptr::null(), ev_shift).is_null());

        let ev_cmd = make_key_event(MOD_CMD | MOD_FN, "\u{F704}", "\u{F704}", KEY_CODE_F1);
        assert_eq!(key_down_monitor_invoke(ptr::null(), ev_cmd), ev_cmd);

        let ev_opt = make_key_event(MOD_OPT | MOD_FN, "\u{F704}", "\u{F704}", KEY_CODE_F1);
        assert_eq!(key_down_monitor_invoke(ptr::null(), ev_opt), ev_opt);

        let ev_ctrl = make_key_event(MOD_CTRL | MOD_FN, "\u{F704}", "\u{F704}", KEY_CODE_F1);
        assert_eq!(key_down_monitor_invoke(ptr::null(), ev_ctrl), ev_ctrl);
    }
}

#[test]
fn edit_shortcut_reads_real_nsevent_characters_ignoring_modifiers() {
    // SAFETY: Pool lives in this stack frame and drops in LIFO order on this thread.
    let _pool = unsafe { TestAutoreleasePool::new() };
    // SAFETY: Headless `NSEvent` objects created inside `_pool`.
    unsafe {
        // AZERTY Cmd+A: characters="q", charactersIgnoringModifiers="a", keyCode=12.
        let ev_azerty_a = make_key_event(MOD_CMD, "q", "a", 12);
        assert_eq!(
            edit_shortcut_for_event(ev_azerty_a, 12),
            Some(EditShortcut::SelectAll)
        );

        // Ctrl+A carries control char "\x01" in characters and "a" in charactersIgnoringModifiers.
        let ev_ctrl_a = make_key_event(MOD_CTRL, "\x01", "a", 12);
        assert_eq!(
            edit_shortcut_for_event(ev_ctrl_a, 12),
            Some(EditShortcut::SelectAll)
        );

        // AZERTY Cmd+Q on ANSI keyCode 0 must NOT fall back to SelectAll.
        let ev_azerty_q = make_key_event(MOD_CMD, "a", "q", 0);
        assert_eq!(edit_shortcut_for_event(ev_azerty_q, 0), None);

        // Cyrillic non-ASCII falls back to physical ANSI keyCode 0 -> SelectAll.
        let ev_cyrillic = make_key_event(MOD_CMD, "ф", "ф", 0);
        assert_eq!(
            edit_shortcut_for_event(ev_cyrillic, 0),
            Some(EditShortcut::SelectAll)
        );
    }
}
