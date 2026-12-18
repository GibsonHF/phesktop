//! macOS `UNMutableNotificationContent::setSound:` interception for `OnePingPerDM` and
//! `NotificationVolume`.
//!
//! Strictly lazy: attaches zero Objective-C swizzles until `OnePingPerDM` or `NotificationVolume`
//! is enabled. When disabled after attachment, the swizzled methods immediately forward to the
//! original implementations with a single relaxed atomic check.

#[cfg(target_os = "macos")]
mod sound_play;

/// Synchronizes macOS notification sound interception with the active plugin state.
pub(super) fn sync_active(enabled: bool) {
    #[cfg(all(target_os = "macos", test))]
    macos::record_sync_for_tests(enabled);
    #[cfg(all(target_os = "macos", not(test)))]
    macos::sync_active(enabled);
    #[cfg(not(target_os = "macos"))]
    let _ = enabled;
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_char, c_void, CStr};
    #[cfg(not(test))]
    use std::panic::{self, AssertUnwindSafe};
    #[cfg(not(test))]
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    #[cfg(not(test))]
    use std::sync::atomic::AtomicUsize;
    use std::sync::{LazyLock, Mutex, PoisonError};
    #[cfg(not(test))]
    use std::time::Instant;

    use phencord_common::health::{self, HookState};

    #[cfg(not(test))]
    use super::sound_play::{nsstring_to_rust, try_play_scaled_sound, AutoreleasePool};
    #[cfg(not(test))]
    use super::super::alert_queue::{
        is_safe_bundle_sound_filename, resolve_set_sound_action, NamedSoundCache,
    };
    use super::super::alert_queue::{
        decide_os_notification_sound, parse_channel_id_from_thread_id,
        should_consume_alert_for_os_sound, take_message_alert_matching, OsNotificationSoundAction,
    };

    #[cfg(not(test))]
    type SetSoundFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void);
    #[cfg(not(test))]
    type SoundNamedFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void;

    #[cfg(not(test))]
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    #[cfg(not(test))]
    static HOOKED: AtomicBool = AtomicBool::new(false);
    #[cfg(not(test))]
    static ATTACH_LOCK: Mutex<()> = Mutex::new(());
    #[cfg(not(test))]
    static ORIG_SET_SOUND: AtomicUsize = AtomicUsize::new(0);
    #[cfg(not(test))]
    static ORIG_SOUND_NAMED: AtomicUsize = AtomicUsize::new(0);

    #[cfg(not(test))]
    static NAMED_SOUNDS: LazyLock<Mutex<NamedSoundCache>> =
        LazyLock::new(|| Mutex::new(NamedSoundCache::default()));

    #[link(name = "UserNotifications", kind = "framework")]
    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn class_getInstanceMethod(cls: *mut c_void, sel: *mut c_void) -> *mut c_void;
        fn class_getClassMethod(cls: *mut c_void, sel: *mut c_void) -> *mut c_void;
        fn method_getImplementation(method: *mut c_void) -> *const c_void;
        #[cfg(not(test))]
        fn method_setImplementation(method: *mut c_void, imp: *const c_void) -> *const c_void;
        #[cfg(not(test))]
        fn objc_msgSend();
    }

    #[inline]
    unsafe fn sel(name: &CStr) -> *mut c_void {
        // SAFETY: `name` is a static NUL-terminated ObjC selector name.
        unsafe { sel_registerName(name.as_ptr()) }
    }

    /// Evaluates active plugin policy (`OnePingPerDM`, `NotificationVolume`) for a macOS
    /// `UNMutableNotificationContent::setSound:` call.
    pub(in super::super) fn evaluate_os_notification_sound(
        thread_id: Option<&str>,
        raw_sound_name: Option<&str>,
    ) -> OsNotificationSoundAction {
        let channel_hint = thread_id.and_then(parse_channel_id_from_thread_id);
        let one_ping_muted = if crate::plugins::notifications_state::is_one_ping_per_dm_enabled()
            && should_consume_alert_for_os_sound(raw_sound_name, channel_hint)
        {
            take_message_alert_matching(channel_hint, None).is_some_and(|(ch, msg)| {
                crate::plugins::notifications_state::should_mute_message_ping(ch, msg)
            })
        } else {
            false
        };
        let nv = crate::plugins::voice_audio::notification_volume_state();
        decide_os_notification_sound(one_ping_muted, nv.enabled, nv.volume_percent)
    }

    #[cfg(not(test))]
    unsafe extern "C" fn swizzled_sound_named(
        cls: *mut c_void,
        cmd: *mut c_void,
        ns_name: *mut c_void,
    ) -> *mut c_void {
        let orig_raw = ORIG_SOUND_NAMED.load(Ordering::Acquire);
        if orig_raw == 0 {
            return ptr::null_mut();
        }
        // SAFETY: `ORIG_SOUND_NAMED` was stored with Release ordering before swizzling.
        let orig: SoundNamedFn = unsafe { std::mem::transmute(orig_raw) };
        // SAFETY: Forwarding original arguments to `+[UNNotificationSound soundNamed:]`.
        let sound = unsafe { orig(cls, cmd, ns_name) };
        if !sound.is_null() && ACTIVE.load(Ordering::Relaxed) {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                // SAFETY: Reading `NSString*` inside a scoped autorelease pool.
                let name = unsafe {
                    let _pool = AutoreleasePool::new();
                    nsstring_to_rust(ns_name)
                };
                if let Some(name) = name.filter(|s| is_safe_bundle_sound_filename(s)) {
                    NAMED_SOUNDS
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .record(sound as usize, name, Instant::now());
                }
            }));
        }
        sound
    }

    #[cfg(not(test))]
    unsafe extern "C" fn swizzled_set_sound(
        this: *mut c_void,
        cmd: *mut c_void,
        sound: *mut c_void,
    ) {
        let orig_raw = ORIG_SET_SOUND.load(Ordering::Acquire);
        if orig_raw == 0 {
            return;
        }
        // SAFETY: `ORIG_SET_SOUND` was stored with Release ordering before swizzling.
        let orig: SetSoundFn = unsafe { std::mem::transmute(orig_raw) };
        if !ACTIVE.load(Ordering::Relaxed) || sound.is_null() {
            // SAFETY: Forwarding original receiver, selector, and sound untouched.
            unsafe { orig(this, cmd, sound) };
            return;
        }

        let action = panic::catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: Reads `threadIdentifier` and compares against `defaultSound` inside a pool.
            let (thread_id, is_default) = unsafe {
                let _pool = AutoreleasePool::new();
                let msg0: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
                    std::mem::transmute(objc_msgSend as *const ());
                let tid_ns = if this.is_null() {
                    ptr::null_mut()
                } else {
                    msg0(this, sel(c"threadIdentifier"))
                };
                let tid = nsstring_to_rust(tid_ns);
                let snd_cls = objc_getClass(c"UNNotificationSound".as_ptr());
                let def = if snd_cls.is_null() {
                    ptr::null_mut()
                } else {
                    msg0(snd_cls, sel(c"defaultSound"))
                };
                let is_default = if def.is_null() {
                    false
                } else {
                    let msg_eq: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> u8 =
                        std::mem::transmute(objc_msgSend as *const ());
                    msg_eq(sound, sel(c"isEqual:"), def) != 0
                };
                (tid, is_default)
            };
            let raw_name = if is_default {
                None
            } else {
                NAMED_SOUNDS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .lookup(sound as usize, Instant::now())
            };
            let decision =
                evaluate_os_notification_sound(thread_id.as_deref(), raw_name.as_deref());
            (decision, raw_name)
        }))
        .ok();

        let suppress_os_sound = match action {
            Some((decision, raw_name)) => resolve_set_sound_action(
                decision,
                raw_name.as_deref(),
                try_play_scaled_sound,
            ),
            None => false,
        };
        let effective = if suppress_os_sound {
            ptr::null_mut()
        } else {
            sound
        };
        // SAFETY: Forwarding receiver, selector, and either `nil` (suppressed/replaced) or original `sound`.
        unsafe { orig(this, cmd, effective) };
    }

    pub(in super::super) struct NotificationMethods {
        pub(in super::super) set_sound: (*mut c_void, *const c_void),
        pub(in super::super) sound_named: Option<(*mut c_void, *const c_void)>,
    }

    pub(in super::super) unsafe fn lookup_notification_methods(
    ) -> Result<NotificationMethods, &'static str> {
        // SAFETY: Static NUL-terminated ObjC class and selector names.
        unsafe {
            let content_cls = objc_getClass(c"UNMutableNotificationContent".as_ptr());
            if content_cls.is_null() {
                return Err("UNMutableNotificationContent class not found");
            }
            let set_sound_m = class_getInstanceMethod(content_cls, sel(c"setSound:"));
            if set_sound_m.is_null() {
                return Err("-[UNMutableNotificationContent setSound:] not found");
            }
            let set_sound_orig = method_getImplementation(set_sound_m);
            if set_sound_orig.is_null() {
                return Err("-[UNMutableNotificationContent setSound:] IMP missing");
            }
            let sound_named = {
                let snd_cls = objc_getClass(c"UNNotificationSound".as_ptr());
                if snd_cls.is_null() {
                    None
                } else {
                    let m = class_getClassMethod(snd_cls, sel(c"soundNamed:"));
                    if m.is_null() {
                        None
                    } else {
                        let orig = method_getImplementation(m);
                        (!orig.is_null()).then_some((m, orig))
                    }
                }
            };
            Ok(NotificationMethods {
                set_sound: (set_sound_m, set_sound_orig),
                sound_named,
            })
        }
    }

    fn report_swizzle_health(result: Result<(), &'static str>) -> bool {
        match result {
            Ok(()) => {
                log::info!(
                    "mac_notifications: lazily swizzled -[UNMutableNotificationContent setSound:]"
                );
                health::set_subsystem(
                    "mac_notifications",
                    HookState::Active,
                    "UNMutableNotificationContent setSound: swizzled",
                );
                true
            }
            Err(reason) => {
                log::warn!("mac_notifications: failed to swizzle setSound:: {reason}");
                health::set_subsystem("mac_notifications", HookState::Failed, reason);
                false
            }
        }
    }

    pub(in super::super) fn ensure_swizzled_with<T>(
        hooked: &AtomicBool,
        lookup: impl FnOnce() -> Result<T, &'static str>,
        install: impl FnOnce(T),
    ) -> bool {
        if hooked.load(Ordering::Acquire) {
            return true;
        }
        let res = lookup().map(|found| {
            install(found);
            hooked.store(true, Ordering::Release);
        });
        report_swizzle_health(res)
    }

    #[cfg(not(test))]
    fn ensure_swizzled() {
        if HOOKED.load(Ordering::Acquire) {
            return;
        }
        let _guard = ATTACH_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        ensure_swizzled_with(
            &HOOKED,
            || {
                // SAFETY: Queries runtime methods of `UNMutableNotificationContent` and `UNNotificationSound`.
                unsafe { lookup_notification_methods() }
            },
            |methods| {
                let (set_sound_m, set_sound_orig) = methods.set_sound;
                if let Some((named_m, named_orig)) = methods.sound_named {
                    ORIG_SOUND_NAMED.store(named_orig as usize, Ordering::Release);
                    // SAFETY: `ORIG_SOUND_NAMED` was published before replacing `soundNamed:`.
                    unsafe {
                        let _ = method_setImplementation(
                            named_m,
                            swizzled_sound_named as *const c_void,
                        );
                    }
                }
                ORIG_SET_SOUND.store(set_sound_orig as usize, Ordering::Release);
                // SAFETY: `ORIG_SET_SOUND` was published before replacing `setSound:`.
                unsafe {
                    let _ = method_setImplementation(
                        set_sound_m,
                        swizzled_set_sound as *const c_void,
                    );
                }
            },
        );
    }

    #[cfg(not(test))]
    pub(super) fn sync_active(enabled: bool) {
        ACTIVE.store(enabled, Ordering::Release);
        if enabled {
            ensure_swizzled();
        }
    }

    #[cfg(test)]
    static TEST_SYNC_EVENTS: LazyLock<Mutex<Vec<bool>>> = LazyLock::new(|| Mutex::new(Vec::new()));

    #[cfg(test)]
    pub(super) fn record_sync_for_tests(enabled: bool) {
        TEST_SYNC_EVENTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(enabled);
    }

    #[cfg(test)]
    pub(in super::super) fn take_sync_events_for_tests() -> Vec<bool> {
        std::mem::take(
            &mut *TEST_SYNC_EVENTS
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }
}

#[cfg(all(target_os = "macos", test))]
pub(super) use macos::{
    ensure_swizzled_with, evaluate_os_notification_sound, lookup_notification_methods,
    take_sync_events_for_tests,
};
#[cfg(all(target_os = "macos", test))]
pub(super) use sound_play::{resolve_in_bundle_path_for_tests, try_play_scaled_sound};
