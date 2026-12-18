//! OS-native dock & taskbar badge suppression for `NoSystemBadge` (`noSystemBadge.discordDesktop`).
//!
//! Strictly lazy: attaches zero runtime hooks until `NoSystemBadge` is actually enabled.
//! - macOS: swizzles `-[NSDockTile setBadgeLabel:]` and clears the current dock tile badge.
//! - Windows: two reversible code patches in Discord: the taskbar badge updater passes no overlay
//!   icon and the tray picks its plain icon instead of the unread one. Both take effect with the
//!   next badge or tray update.

/// Records the Windows patch sites. Changes nothing.
pub fn init(base_live: usize, sigs: &phencord_sigscan::PluginHookSigs) {
    #[cfg(all(target_os = "windows", not(test)))]
    windows::init(
        base_live,
        sigs.taskbar_overlay_patch.clone(),
        sigs.tray_unread_patch.clone(),
    );
    #[cfg(not(all(target_os = "windows", not(test))))]
    let _ = (base_live, sigs);
}

/// Synchronizes native system-badge suppression with the current `NoSystemBadge` enabled state.
/// Returns `(busy, failed)` on platforms that apply runtime code patches.
pub fn sync_active(enabled: bool, is_final_retry: bool) -> (bool, bool) {
    #[cfg(test)]
    test_recorder::record(enabled);
    #[cfg(all(target_os = "macos", not(test)))]
    {
        let _ = is_final_retry;
        macos::sync_active(enabled);
        (false, false)
    }
    #[cfg(all(target_os = "windows", not(test)))]
    {
        windows::sync_active(enabled, is_final_retry)
    }
    #[cfg(not(all(any(target_os = "macos", target_os = "windows"), not(test))))]
    {
        let _ = (enabled, is_final_retry);
        (false, false)
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_char, c_void, CStr};
    #[cfg(not(test))]
    use std::ptr;
    #[cfg(not(test))]
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::{AtomicBool, Ordering};
    #[cfg(not(test))]
    use std::sync::{Mutex, PoisonError};

    use phencord_common::health::{self, HookState};

    #[cfg(not(test))]
    type SetBadgeLabelFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void);

    #[cfg(not(test))]
    static HOOKED: AtomicBool = AtomicBool::new(false);
    #[cfg(not(test))]
    static ATTACH_LOCK: Mutex<()> = Mutex::new(());
    #[cfg(not(test))]
    static ORIG_SET_BADGE_LABEL: AtomicUsize = AtomicUsize::new(0);

    #[link(name = "AppKit", kind = "framework")]
    #[link(name = "objc")]
    unsafe extern "C" {
        #[cfg(not(test))]
        static _dispatch_main_q: c_void;
        #[cfg(not(test))]
        fn dispatch_async_f(
            queue: *const c_void,
            context: *mut c_void,
            work: unsafe extern "C" fn(*mut c_void),
        );
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn class_getInstanceMethod(cls: *mut c_void, sel: *mut c_void) -> *mut c_void;
        fn method_getImplementation(method: *mut c_void) -> *const c_void;
        #[cfg(not(test))]
        fn method_setImplementation(method: *mut c_void, imp: *const c_void) -> *const c_void;
        #[cfg(not(test))]
        fn objc_msgSend();
    }

    #[inline]
    unsafe fn sel(name: &CStr) -> *mut c_void {
        // SAFETY: `name` is a NUL-terminated static ObjC selector name.
        unsafe { sel_registerName(name.as_ptr()) }
    }

    #[cfg(not(test))]
    unsafe extern "C" fn swizzled_set_badge_label(
        this: *mut c_void,
        cmd: *mut c_void,
        label: *mut c_void,
    ) {
        let orig_raw = ORIG_SET_BADGE_LABEL.load(Ordering::Acquire);
        if orig_raw == 0 {
            return;
        }
        // SAFETY: `ORIG_SET_BADGE_LABEL` was stored with Release ordering before swizzling.
        let orig: SetBadgeLabelFn = unsafe { std::mem::transmute(orig_raw) };
        let effective = if crate::plugins::notifications_state::should_suppress_system_badge() {
            ptr::null_mut()
        } else {
            label
        };
        // SAFETY: Calling original `-[NSDockTile setBadgeLabel:]` IMP with valid receiver/selector/label.
        unsafe { orig(this, cmd, effective) };
    }

    /// Looks up `(method, orig_imp)` for `-[<class_name> <selector_name>]`.
    unsafe fn lookup_instance_method(
        class_name: &CStr,
        selector_name: &CStr,
    ) -> Result<(*mut c_void, *const c_void), &'static str> {
        // SAFETY: `class_name` and `selector_name` are NUL-terminated static ObjC names.
        unsafe {
            let cls = objc_getClass(class_name.as_ptr());
            if cls.is_null() {
                return Err("NSDockTile class not found");
            }
            let method = class_getInstanceMethod(cls, sel(selector_name));
            if method.is_null() {
                return Err("-[NSDockTile setBadgeLabel:] not found");
            }
            let orig = method_getImplementation(method);
            if orig.is_null() {
                return Err("-[NSDockTile setBadgeLabel:] implementation missing");
            }
            Ok((method, orig))
        }
    }

    fn report_swizzle_health(result: Result<(), &'static str>) -> bool {
        match result {
            Ok(()) => {
                log::info!("system_badge: lazily swizzled -[NSDockTile setBadgeLabel:]");
                health::set_subsystem("system_badge", HookState::Active, "NSDockTile swizzled");
                true
            }
            Err(reason) => {
                log::warn!("system_badge: failed to swizzle NSDockTile: {reason}");
                health::set_subsystem("system_badge", HookState::Failed, reason);
                false
            }
        }
    }

    fn ensure_swizzled_with<M, I>(
        hooked: &AtomicBool,
        lookup: impl FnOnce() -> Result<(M, I), &'static str>,
        install: impl FnOnce(M, I),
    ) -> bool {
        if hooked.load(Ordering::Acquire) {
            return true;
        }
        let result = lookup().map(|(method, orig)| {
            install(method, orig);
            hooked.store(true, Ordering::Release);
        });
        report_swizzle_health(result)
    }

    #[cfg(not(test))]
    fn ensure_swizzled() {
        if HOOKED.load(Ordering::Acquire) {
            return;
        }
        let _guard = ATTACH_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = ensure_swizzled_with(
            &HOOKED,
            // SAFETY: Static NUL-terminated ObjC class and selector names.
            || unsafe { lookup_instance_method(c"NSDockTile", c"setBadgeLabel:") },
            |method, orig| {
                // Publish original IMP before swapping method implementation.
                ORIG_SET_BADGE_LABEL.store(orig as usize, Ordering::Release);
                // SAFETY: `method` is `-[NSDockTile setBadgeLabel:]` and `ORIG_SET_BADGE_LABEL`
                // has already been published with Release ordering.
                unsafe {
                    let _ =
                        method_setImplementation(method, swizzled_set_badge_label as *const c_void);
                }
            },
        );
    }

    #[cfg(not(test))]
    unsafe extern "C" fn clear_dock_badge_main(_ctx: *mut c_void) {
        // SAFETY: Dispatched onto `_dispatch_main_q`; clears `NSApp.dockTile.badgeLabel = nil`.
        let _ = std::panic::catch_unwind(|| unsafe {
            let app_cls = objc_getClass(c"NSApplication".as_ptr());
            if app_cls.is_null() {
                return;
            }
            let msg0: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let app = msg0(app_cls, sel(c"sharedApplication"));
            if app.is_null() {
                return;
            }
            let tile = msg0(app, sel(c"dockTile"));
            if tile.is_null() {
                return;
            }
            let msg1: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
                std::mem::transmute(objc_msgSend as *const ());
            msg1(tile, sel(c"setBadgeLabel:"), ptr::null_mut());
        });
    }

    #[cfg(not(test))]
    pub fn sync_active(enabled: bool) {
        if !enabled {
            return;
        }
        ensure_swizzled();
        // SAFETY: `_dispatch_main_q` is GCD's static main queue and `clear_dock_badge_main` is a valid C callback.
        unsafe {
            dispatch_async_f(
                &_dispatch_main_q as *const c_void,
                ptr::null_mut(),
                clear_dock_badge_main,
            );
        }
    }

    #[cfg(test)]
    mod tests;
}

#[cfg(all(target_os = "windows", not(test)))]
mod windows {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, PoisonError};

    use phencord_common::health::{self, HookState};
    use phencord_hook::HookError;
    use phencord_sigscan::CodePatch;

    static REPORTED_HEALTH: AtomicBool = AtomicBool::new(false);

    struct Site {
        label: &'static str,
        patch: CodePatch,
        applied: bool,
    }

    struct Sites {
        base_live: usize,
        list: Vec<Site>,
    }

    static SITES: Mutex<Sites> = Mutex::new(Sites {
        base_live: 0,
        list: Vec::new(),
    });

    pub fn init(base_live: usize, overlay: Option<CodePatch>, tray: Option<CodePatch>) {
        let mut sites = SITES.lock().unwrap_or_else(PoisonError::into_inner);
        sites.base_live = base_live;
        sites.list = [("taskbar badge", overlay), ("tray unread icon", tray)]
            .into_iter()
            .filter_map(|(label, patch)| {
                patch.map(|patch| Site {
                    label,
                    patch,
                    applied: false,
                })
            })
            .collect();
        if sites.list.len() < 2 {
            log::info!(
                "system_badge: {} of 2 patch sites found, NoSystemBadge leaves the rest",
                sites.list.len()
            );
        }
    }

    pub fn sync_active(enabled: bool, is_final_retry: bool) -> (bool, bool) {
        let mut sites = SITES.lock().unwrap_or_else(PoisonError::into_inner);
        let base_live = sites.base_live;
        let mut busy = false;
        let mut failed = false;
        for site in sites.list.iter_mut().filter(|s| s.applied != enabled) {
            let (expected, next) = if enabled {
                (&site.patch.orig_bytes, &site.patch.patch_bytes)
            } else {
                (&site.patch.patch_bytes, &site.patch.orig_bytes)
            };
            let addr = base_live.wrapping_add(site.patch.rva as usize);
            // SAFETY: `addr` is a code address the scanner validated in this image, readable for
            // the length of the patch.
            let live = unsafe { std::slice::from_raw_parts(addr as *const u8, expected.len()) };
            if live != expected.as_slice() {
                log::warn!(
                    "system_badge: unexpected bytes at the {}, left alone",
                    site.label
                );
                failed = true;
                continue;
            }
            // SAFETY: The live bytes match, `patch_bytes` handles page protection and the icache.
            match unsafe { phencord_hook::patch_bytes(addr, next) } {
                Ok(_) => {
                    site.applied = enabled;
                    log::info!(
                        "system_badge: {} {}",
                        if enabled { "hid the" } else { "restored the" },
                        site.label
                    );
                }
                Err(HookError::Busy { .. }) => {
                    busy = true;
                    log::warn!("system_badge: {} busy, will retry", site.label);
                }
                Err(e) => {
                    failed = true;
                    log::warn!("system_badge: could not patch the {}: {e}", site.label);
                }
            }
        }
        let applied = sites.list.iter().filter(|s| s.applied).count();
        if busy && !is_final_retry {
            REPORTED_HEALTH.store(true, Ordering::Release);
            health::set_subsystem(
                "system_badge",
                HookState::Pending,
                format!("{applied}/2 patches (retrying busy)"),
            );
        } else if enabled {
            REPORTED_HEALTH.store(true, Ordering::Release);
            let state = if applied == 2 && !busy && !failed {
                HookState::Active
            } else {
                HookState::Failed
            };
            health::set_subsystem("system_badge", state, format!("{applied}/2 patches"));
        } else if applied > 0 || busy || failed {
            REPORTED_HEALTH.store(true, Ordering::Release);
            health::set_subsystem(
                "system_badge",
                HookState::Failed,
                format!("{applied}/2 patches still applied"),
            );
        } else if REPORTED_HEALTH.load(Ordering::Acquire) {
            health::set_subsystem("system_badge", HookState::Skipped, "0/2 patches");
        }
        (busy, failed)
    }
}

#[cfg(test)]
pub use test_recorder::{
    last_sync_active_for_tests, reset_for_tests as reset_sync_active_for_tests,
    saw_sync_false_for_tests,
};

#[cfg(test)]
mod test_recorder {
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

    // 0 = uncalled, 1 = Some(false), 2 = Some(true)
    static LAST_SYNC_ACTIVE: AtomicU8 = AtomicU8::new(0);
    static SAW_SYNC_FALSE: AtomicBool = AtomicBool::new(false);

    pub(super) fn record(enabled: bool) {
        LAST_SYNC_ACTIVE.store(if enabled { 2 } else { 1 }, Ordering::Release);
        if !enabled {
            SAW_SYNC_FALSE.store(true, Ordering::Release);
        }
    }

    pub fn reset_for_tests() {
        LAST_SYNC_ACTIVE.store(0, Ordering::Release);
        SAW_SYNC_FALSE.store(false, Ordering::Release);
    }

    pub fn last_sync_active_for_tests() -> Option<bool> {
        match LAST_SYNC_ACTIVE.load(Ordering::Acquire) {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        }
    }

    pub fn saw_sync_false_for_tests() -> bool {
        SAW_SYNC_FALSE.load(Ordering::Acquire)
    }
}
