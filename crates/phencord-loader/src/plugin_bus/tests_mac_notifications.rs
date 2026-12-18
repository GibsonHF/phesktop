//! Integration tests for async message-alert correlation and macOS OS notification sound handling.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::{MutexGuard, PoisonError};

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::plugins::api::HookCaps;

use super::alert_queue::clear_message_alerts;
use super::audio_voice::detour_send_sound_cmd;
use super::client_actions::detour_message_alert;
use super::{ORIG_MESSAGE_ALERT, ORIG_SOUND_CMD_SEND};

thread_local! {
    static SENT_VOL: Cell<Option<f32>> = const { Cell::new(None) };
}

unsafe extern "C" fn fake_send(sret: *mut c_void, _ch: *mut c_void, cmd: *mut u8) -> *mut c_void {
    // SAFETY: `cmd` is a test one-shot buffer with volume `f32` at `+0x04`.
    let vol = unsafe { cmd.add(0x04).cast::<f32>().read_unaligned() };
    SENT_VOL.with(|v| v.set(Some(vol)));
    sret
}

unsafe extern "C" fn fake_alert(
    sret: *mut c_void,
    _client: *mut c_void,
    _channel: u64,
    _message: u64,
    _prefs: *mut c_void,
    _focused: u8,
) -> *mut c_void {
    sret
}

struct Env {
    _lock: MutexGuard<'static, ()>,
    _global: MutexGuard<'static, ()>,
}

fn apply(cfg: &PhencordConfig) {
    crate::plugins::apply_config(cfg);
    let caps = cfg
        .plugins
        .iter()
        .filter(|(_, on)| **on)
        .filter_map(|(id, _)| crate::plugins::find_spec(id))
        .fold(HookCaps::NONE, |caps, spec| caps.union(spec.capabilities));
    super::set_active_caps(caps);
}

impl Env {
    fn with_plugins(ids: &[&str], cfg: &mut PhencordConfig) -> Self {
        let lock = crate::plugins::api::THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let global = crate::plugins::notifications_state::GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        crate::plugins::reset_for_tests();
        // Pin an arm64 macOS platform so availability rules allow `onePingPerDM` and
        // `notificationVolume` regardless of whether CI runs on Linux, Windows, or Intel Mac.
        crate::plugins::set_platform_for_tests(Some(crate::plugins::TargetPlatform::MACOS_ARM64));
        crate::plugins::api::clear_current_user_id_for_tests();
        clear_message_alerts();
        cfg.fake_nitro.enabled = crate::plugins::fakenitro::was_hooked_at_boot();
        for id in ids {
            cfg.plugins.insert((*id).to_owned(), true);
        }
        crate::plugins::init_at_boot(&PhencordConfig {
            fake_nitro: cfg.fake_nitro.clone(),
            ..PhencordConfig::default()
        });
        apply(cfg);
        Self {
            _lock: lock,
            _global: global,
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        ORIG_SOUND_CMD_SEND.store(0, Ordering::Release);
        ORIG_MESSAGE_ALERT.store(0, Ordering::Release);
        clear_message_alerts();
        let mut off = PhencordConfig::default();
        off.fake_nitro.enabled = crate::plugins::fakenitro::was_hooked_at_boot();
        apply(&off);
        super::set_active_caps(HookCaps::NONE);
        crate::plugins::reset_for_tests();
        crate::plugins::api::clear_current_user_id_for_tests();
    }
}

#[repr(C, align(16))]
struct Cmd([u8; 0x80]);

fn one_shot(path: &'static str, volume: f32) -> Cmd {
    let mut cmd = Cmd([0u8; 0x80]);
    cmd.0[0] = 1;
    cmd.0[4..8].copy_from_slice(&volume.to_ne_bytes());
    cmd.0[0x40..0x48].copy_from_slice(&(path.as_ptr() as usize).to_ne_bytes());
    cmd.0[0x48..0x50].copy_from_slice(&path.len().to_ne_bytes());
    cmd
}

fn record_alert(channel: u64, message: u64) {
    let mut sret = [0u8; 16];
    let p = sret.as_mut_ptr().cast::<c_void>();
    // SAFETY: `ORIG_MESSAGE_ALERT` holds `fake_alert`.
    unsafe {
        detour_message_alert(p, p, channel, message, p, 0);
    }
}

fn play_one_shot(path: &'static str, volume: f32) -> f32 {
    let mut sret = [0u8; 16];
    let p = sret.as_mut_ptr().cast::<c_void>();
    let mut cmd = one_shot(path, volume);
    SENT_VOL.with(|v| v.set(None));
    // SAFETY: `ORIG_SOUND_CMD_SEND` holds `fake_send` and `cmd` is valid.
    unsafe { detour_send_sound_cmd(p, p, cmd.0.as_mut_ptr()) };
    SENT_VOL.with(Cell::get).expect("sound command forwarded")
}

#[test]
#[cfg_attr(
    not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )),
    ignore = "the one-shot layout of this client was not checked"
)]
fn concurrent_and_cross_thread_alerts_do_not_mispair() {
    let mut cfg = PhencordConfig::default();
    let _env = Env::with_plugins(&["onePingPerDM"], &mut cfg);
    ORIG_SOUND_CMD_SEND.store(fake_send as *const () as usize, Ordering::Release);
    ORIG_MESSAGE_ALERT.store(fake_alert as *const () as usize, Ordering::Release);
    crate::plugins::dispatch_gateway_event(
        "READY",
        &json!({ "user": { "id": "42" }, "private_channels": [{ "id": "900", "type": 1 }] }),
    );

    // Two DM alerts fire back-to-back before either async sound callback completes.
    record_alert(900, 1);
    record_alert(900, 2);

    // Interleaved voice sound must not consume either message alert.
    assert!((play_one_shot("sounds/user_join.mp3", 0.4) - 0.4).abs() < 1e-6);
    // First unread DM message plays; second unread DM message is muted.
    assert!((play_one_shot("sounds/message1.mp3", 1.0) - 1.0).abs() < 1e-6);
    assert!((play_one_shot("sounds/message1.mp3", 1.0) - 0.0).abs() < 1e-6);

    // Alert recorded on another thread is still paired when sound fires on this thread.
    std::thread::spawn(|| record_alert(900, 3)).join().unwrap();
    assert!((play_one_shot("sounds/message1.mp3", 1.0) - 0.0).abs() < 1e-6);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_os_notification_sound_enforces_one_ping_and_notification_volume() {
    use super::alert_queue::{decide_os_notification_sound, OsNotificationSoundAction};
    use super::mac_notifications::evaluate_os_notification_sound;

    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("notificationVolume", "notificationVolume", json!(50.0));
    let _env = Env::with_plugins(&["onePingPerDM", "notificationVolume"], &mut cfg);
    ORIG_MESSAGE_ALERT.store(fake_alert as *const () as usize, Ordering::Release);
    crate::plugins::dispatch_gateway_event(
        "READY",
        &json!({ "user": { "id": "42" }, "private_channels": [{ "id": "900", "type": 1 }] }),
    );

    // Real Discord Phoenix staged filename format passed to `+[UNNotificationSound soundNamed:]`.
    let staged = "discord-phoenix-discord_message1-0123456789abcdef.m4a";

    // Enqueue DM alert + guild alert concurrently, then resolve out of order via threadIdentifier.
    record_alert(900, 1);
    record_alert(500, 10);
    record_alert(900, 2);

    // Guild channel 500 finishes first: not muted by onePingPerDM, scaled to 50%.
    assert_eq!(
        evaluate_os_notification_sound(Some("500"), Some(staged)),
        OsNotificationSoundAction::ReplaceWithScaled { volume: 0.5 }
    );
    // DM 900 msg 1 finishes next: first unread DM allowed, scaled to 50%.
    assert_eq!(
        evaluate_os_notification_sound(Some("900"), Some(staged)),
        OsNotificationSoundAction::ReplaceWithScaled { volume: 0.5 }
    );
    // DM 900 msg 2 (sound-only notification with no threadIdentifier): muted by onePingPerDM.
    assert_eq!(
        evaluate_os_notification_sound(None, Some(staged)),
        OsNotificationSoundAction::Suppress
    );

    // At 0% notificationVolume, even guild notifications are suppressed.
    cfg.set_plugin_setting("notificationVolume", "notificationVolume", json!(0.0));
    apply(&cfg);
    record_alert(500, 11);
    assert_eq!(
        evaluate_os_notification_sound(Some("500"), Some(staged)),
        OsNotificationSoundAction::Suppress
    );

    // At 100% notificationVolume, unmuted pings pass through untouched.
    cfg.set_plugin_setting("notificationVolume", "notificationVolume", json!(100.0));
    apply(&cfg);
    record_alert(500, 12);
    assert_eq!(
        evaluate_os_notification_sound(Some("500"), Some(staged)),
        OsNotificationSoundAction::PassThrough
    );
    // Repeat DM ping still suppressed even at 100% volume.
    record_alert(900, 3);
    assert_eq!(
        evaluate_os_notification_sound(Some("900"), Some(staged)),
        OsNotificationSoundAction::Suppress
    );

    assert_eq!(
        decide_os_notification_sound(false, false, 25.0),
        OsNotificationSoundAction::PassThrough
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_notification_objc_methods_and_staged_bundle_lookup_work() {
    use std::sync::atomic::AtomicBool;

    use phencord_common::health;

    use super::mac_notifications::{
        ensure_swizzled_with, lookup_notification_methods, resolve_in_bundle_path_for_tests,
        try_play_scaled_sound,
    };

    // SAFETY: Read-only Objective-C runtime class/method lookup.
    let methods = unsafe { lookup_notification_methods() }
        .expect("UNMutableNotificationContent setSound: should exist");
    assert!(!methods.set_sound.0.is_null());
    assert!(!methods.set_sound.1.is_null());
    let (named_m, named_orig) = methods
        .sound_named
        .expect("UNNotificationSound soundNamed: should exist");
    assert!(!named_m.is_null());
    assert!(!named_orig.is_null());

    // Empirically verify resolution order: staged `~/Library/Sounds/<raw_name>` first,
    // falling back to `Contents/Resources/discord_message1.m4a` via `NSBundle`.
    struct TempDirGuard(std::path::PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let tmp_root = std::env::temp_dir().join(format!(
        "phencord-bundle-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _tmp_guard = TempDirGuard(tmp_root.clone());
    let sounds_dir = tmp_root.join("Sounds");
    let tmp_app = tmp_root.join("TestApp.app");
    let res_dir = tmp_app.join("Contents").join("Resources");
    std::fs::create_dir_all(&sounds_dir).unwrap();
    std::fs::create_dir_all(&res_dir).unwrap();
    let staged = "discord-phoenix-discord_message1-0123456789abcdef.m4a";
    std::fs::write(res_dir.join("discord_message1.m4a"), b"stub").unwrap();

    // When `~/Library/Sounds` lacks the staged file, fall back cleanly to `NSBundle`.
    let from_bundle =
        resolve_in_bundle_path_for_tests(Some(&sounds_dir), tmp_app.to_str().unwrap(), staged);
    assert!(
        from_bundle
            .as_deref()
            .is_some_and(|p| p.ends_with("Contents/Resources/discord_message1.m4a")),
        "expected bundle fallback for staged filename, got {from_bundle:?}"
    );

    // When the staged file exists in `~/Library/Sounds`, prefer it over the bundle fallback.
    std::fs::write(sounds_dir.join(staged), b"staged-stub").unwrap();
    let from_sounds =
        resolve_in_bundle_path_for_tests(Some(&sounds_dir), tmp_app.to_str().unwrap(), staged);
    assert!(
        from_sounds
            .as_deref()
            .is_some_and(|p| p.ends_with(&format!("Sounds/{staged}"))),
        "expected staged Sounds/ file to win, got {from_sounds:?}"
    );
    // Missing sound must return `false` so `swizzled_set_sound` fails open to `orig(this, cmd, sound)`.
    assert!(!try_play_scaled_sound(
        "discord-phoenix-discord_nonexistent_sound-0123456789abcdef.m4a",
        0.5
    ));

    // Lazy swizzle helper reports health and runs install at most once.
    let prev = health::snapshot()
        .subsystems
        .get("mac_notifications")
        .cloned();
    let hooked = AtomicBool::new(false);
    let mut installs = 0usize;
    assert!(!ensure_swizzled_with::<()>(
        &hooked,
        || Err("simulated missing class"),
        |()| installs += 1,
    ));
    assert!(!hooked.load(Ordering::Acquire));
    assert_eq!(installs, 0);

    assert!(ensure_swizzled_with(
        &hooked,
        || Ok(()),
        |()| installs += 1,
    ));
    assert!(hooked.load(Ordering::Acquire));
    assert_eq!(installs, 1);
    assert!(ensure_swizzled_with(
        &hooked,
        || Err("must not run again"),
        |()| installs += 1,
    ));
    assert_eq!(installs, 1);

    if let Some(p) = prev {
        health::set_subsystem("mac_notifications", p.state, p.detail);
    } else {
        health::remove_subsystem("mac_notifications");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_notification_swizzle_stays_lazy_until_one_ping_or_volume_enabled() {
    use super::mac_notifications::take_sync_events_for_tests;

    let mut cfg = PhencordConfig::default();
    let _env = Env::with_plugins(&["secretRingTone"], &mut cfg);
    let _ = take_sync_events_for_tests();

    // Only `secretRingTone` active: OS notification sound swizzle must stay disabled (false).
    super::ensure_caps(HookCaps::SOUND);
    assert_eq!(take_sync_events_for_tests(), vec![false]);

    // Enabling `notificationVolume` activates OS notification sound interception.
    cfg.plugins.insert("notificationVolume".to_owned(), true);
    apply(&cfg);
    assert!(
        take_sync_events_for_tests().contains(&true),
        "notificationVolume must activate macOS notification sound sync"
    );

    // Partial ensure_caps (e.g. FakeNitro message caps) must preserve active state.
    super::ensure_caps(HookCaps::OUTGOING_MESSAGE);
    assert_eq!(take_sync_events_for_tests(), vec![true]);

    // Disabling `notificationVolume` deactivates it cleanly.
    cfg.plugins.insert("notificationVolume".to_owned(), false);
    apply(&cfg);
    assert_eq!(take_sync_events_for_tests().last(), Some(&false));

    // Enabling `onePingPerDM` alone also activates OS notification sound interception.
    cfg.plugins.insert("onePingPerDM".to_owned(), true);
    apply(&cfg);
    assert_eq!(take_sync_events_for_tests().last(), Some(&true));
}
