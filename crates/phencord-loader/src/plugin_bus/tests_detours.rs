//! The sound, message alert, voice join, AFK and streamer mode detours, run against fake
//! trampolines with the real plugins behind them.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{MutexGuard, PoisonError};

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::plugins::api::HookCaps;

use super::audio_voice::{detour_remote_volume, detour_send_sound_cmd, detour_voice_join_guard};
use super::client_actions::{
    detour_afk_move, detour_message_alert, detour_select_channel, detour_voice_tick,
};
use super::{
    ORIG_AFK_MOVE, ORIG_MESSAGE_ALERT, ORIG_REMOTE_VOLUME, ORIG_SELECT_CHANNEL,
    ORIG_SOUND_CMD_SEND, ORIG_VOICE_JOIN_GUARD, ORIG_VOICE_TICK, STREAMER_GET_FN, STREAMER_SET_FN,
};

thread_local! {
    /// `(tag, volume)` of the last command the fake sender received.
    static SENT: Cell<Option<(u8, f32)>> = const { Cell::new(None) };
    static GUARD_RESULT: Cell<Option<u8>> = const { Cell::new(None) };
    static AFK_RAN: Cell<bool> = const { Cell::new(false) };
    static STREAMER_ON: Cell<bool> = const { Cell::new(false) };
    static STREAMER_SETS: Cell<u32> = const { Cell::new(0) };
    /// `(muted, volume)` the fake voice engine command builder received.
    static ENGINE_VOLUME: Cell<Option<(u8, f32)>> = const { Cell::new(None) };
}

unsafe extern "C" fn fake_send(sret: *mut c_void, _ch: *mut c_void, cmd: *mut u8) -> *mut c_void {
    // SAFETY: `cmd` is one of the test buffers below or the detour's copy of one.
    let (tag, vol) = unsafe {
        let tag = *cmd;
        let off = if tag == 0 { 0x18 } else { PLAY_VOLUME_OFF };
        (tag, cmd.add(off).cast::<f32>().read_unaligned())
    };
    SENT.with(|s| s.set(Some((tag, vol))));
    sret
}

unsafe extern "C" fn fake_remote_volume(
    sret: *mut c_void,
    _user_id: *const u8,
    _user_id_len: usize,
    muted: u8,
    volume: f32,
) -> *mut c_void {
    ENGINE_VOLUME.with(|v| v.set(Some((muted, volume))));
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

unsafe extern "C" fn fake_guard(_w: *mut c_void, _id: u64, _flag: u8, _app: *mut c_void) -> u8 {
    0
}

/// Discord's `select_channel` with `join` runs the voice join guard synchronously.
unsafe extern "C" fn fake_select(
    _this: *mut c_void,
    channel_id: u64,
    _join: u8,
    window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: `ORIG_VOICE_JOIN_GUARD` holds `fake_guard`.
    let held = unsafe { detour_voice_join_guard(window, channel_id, 0, app) };
    GUARD_RESULT.with(|r| r.set(Some(held)));
}

unsafe extern "C" fn fake_afk(_: usize, _: usize, _: usize, _: usize, _: usize, _: usize) {
    AFK_RAN.with(|r| r.set(true));
}

unsafe extern "C" fn fake_tick(_app: *mut c_void) {}

unsafe extern "C" fn fake_streamer_get(_app: *mut c_void) -> u8 {
    u8::from(STREAMER_ON.with(Cell::get))
}

unsafe extern "C" fn fake_streamer_set(enabled: u8, _automatic: u8, _app: *mut c_void) {
    STREAMER_ON.with(|s| s.set(enabled != 0));
    STREAMER_SETS.with(|n| n.set(n.get() + 1));
}

struct Env {
    _lock: MutexGuard<'static, ()>,
    _global: MutexGuard<'static, ()>,
}

/// Applies `cfg` and raises the fast-path flags `ensure_caps` would raise in Discord.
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
        // The notification tests change the same plugin state under this lock.
        let global = crate::plugins::notifications_state::GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        crate::plugins::reset_for_tests();
        crate::plugins::api::clear_current_user_id_for_tests();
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
        for slot in [
            &ORIG_SOUND_CMD_SEND,
            &ORIG_REMOTE_VOLUME,
            &ORIG_MESSAGE_ALERT,
            &ORIG_VOICE_JOIN_GUARD,
            &ORIG_SELECT_CHANNEL,
            &ORIG_AFK_MOVE,
            &ORIG_VOICE_TICK,
            &STREAMER_GET_FN,
            &STREAMER_SET_FN,
        ] {
            slot.store(0, Ordering::Release);
        }
        // Turning the plugins off runs their `on_disable`, which clears their own state.
        let mut off = PhencordConfig::default();
        off.fake_nitro.enabled = crate::plugins::fakenitro::was_hooked_at_boot();
        apply(&off);
        super::set_active_caps(HookCaps::NONE);
        crate::plugins::reset_for_tests();
        crate::plugins::api::clear_current_user_id_for_tests();
    }
}

fn publish(slot: &AtomicUsize, f: usize) {
    slot.store(f, Ordering::Release);
}

#[repr(C, align(16))]
struct Cmd([u8; 0x80]);

const LINUX_LAYOUT: bool = cfg!(all(target_os = "linux", target_arch = "x86_64"));
const NICHE_BASE: u64 = 0x8000_0000_0000_0000;
const PLAY_VOLUME_OFF: usize = if LINUX_LAYOUT { 0x48 } else { 0x04 };
const PLAY_PATH_PTR_OFF: usize = if LINUX_LAYOUT { 0x20 } else { 0x40 };
const PLAY_PATH_LEN_OFF: usize = if LINUX_LAYOUT { 0x28 } else { 0x48 };

fn one_shot(path: &'static str, volume: f32) -> Cmd {
    let mut cmd = Cmd([0u8; 0x80]);
    cmd.0[0] = 1;
    if LINUX_LAYOUT {
        cmd.0[..8].copy_from_slice(&(NICHE_BASE + 1).to_ne_bytes());
    }
    cmd.0[PLAY_VOLUME_OFF..PLAY_VOLUME_OFF + 4].copy_from_slice(&volume.to_ne_bytes());
    cmd.0[PLAY_PATH_PTR_OFF..PLAY_PATH_PTR_OFF + 8]
        .copy_from_slice(&(path.as_ptr() as usize).to_ne_bytes());
    cmd.0[PLAY_PATH_LEN_OFF..PLAY_PATH_LEN_OFF + 8].copy_from_slice(&path.len().to_ne_bytes());
    cmd
}

fn ring(name: &'static str, volume: f32) -> Cmd {
    let mut cmd = Cmd([0u8; 0x80]);
    if LINUX_LAYOUT {
        cmd.0[..8].copy_from_slice(&NICHE_BASE.to_ne_bytes());
    }
    cmd.0[0x08..0x10].copy_from_slice(&(name.as_ptr() as usize).to_ne_bytes());
    cmd.0[0x10..0x18].copy_from_slice(&name.len().to_ne_bytes());
    cmd.0[0x18..0x1c].copy_from_slice(&volume.to_ne_bytes());
    cmd
}

/// Sends `cmd`, optionally right after the alert of `(channel, message)`; returns what Discord got.
fn play(cmd: &mut Cmd, alert: Option<(u64, u64)>) -> (u8, f32) {
    let mut sret = [0u8; 16];
    let sret = sret.as_mut_ptr().cast::<c_void>();
    if let Some((channel, message)) = alert {
        // SAFETY: `ORIG_MESSAGE_ALERT` holds `fake_alert`, which only returns `sret`.
        unsafe {
            detour_message_alert(sret, sret, channel, message, sret, 0);
        }
    }
    SENT.with(|s| s.set(None));
    // SAFETY: `cmd` is a complete test command; `ORIG_SOUND_CMD_SEND` holds `fake_send`.
    unsafe { detour_send_sound_cmd(sret, sret, cmd.0.as_mut_ptr()) };
    SENT.with(Cell::get).expect("command forwarded")
}

#[test]
#[cfg_attr(
    not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    )),
    ignore = "the one-shot layout of this client was not checked"
)]
fn message_sounds_follow_notification_volume_and_one_ping_per_dm() {
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("notificationVolume", "notificationVolume", json!(50.0));
    let _env = Env::with_plugins(&["notificationVolume", "onePingPerDM"], &mut cfg);
    publish(&ORIG_SOUND_CMD_SEND, fake_send as *const () as usize);
    publish(&ORIG_MESSAGE_ALERT, fake_alert as *const () as usize);
    crate::plugins::dispatch_gateway_event(
        "READY",
        &json!({ "user": { "id": "42" }, "private_channels": [{ "id": "900", "type": 1 }] }),
    );

    // Tag 1 one-shot: the volume at +4 is scaled, the first unread DM message pings.
    assert_eq!(
        play(&mut one_shot("sounds/message1.mp3", 1.0), Some((900, 1))),
        (1, 0.5)
    );
    // The next message of the same unread DM is silent.
    assert_eq!(
        play(&mut one_shot("sounds/message1.mp3", 1.0), Some((900, 2))),
        (1, 0.0)
    );
    // A server channel message, and a message sound with no alert before it, keep ringing.
    assert_eq!(
        play(&mut one_shot("sounds/message1.mp3", 1.0), Some((500, 3))),
        (1, 0.5)
    );
    assert_eq!(
        play(&mut one_shot("sounds/message1.mp3", 1.0), None),
        (1, 0.5)
    );
    // A voice sound interleaving during an async alert hop is scaled, not muted, and does not
    // steal the pending DM alert from the delayed message ping that owns it.
    let (_, vol) = play(&mut one_shot("sounds/user_join.mp3", 0.4), Some((900, 4)));
    assert!((vol - 0.2).abs() < 1e-6);
    assert_eq!(
        play(&mut one_shot("sounds/message1.mp3", 1.0), None),
        (1, 0.0)
    );
    // Once consumed, a subsequent message sound with no alert plays at scaled volume.
    assert_eq!(
        play(&mut one_shot("sounds/message1.mp3", 1.0), None),
        (1, 0.5)
    );
    // Tag 0 ring: the volume at +0x18 is scaled.
    assert_eq!(play(&mut ring("call_ringing", 1.0), None), (0, 0.5));

    // Reading the DM resets the limit.
    crate::plugins::dispatch_gateway_event(
        "MESSAGE_ACK",
        &json!({ "channel_id": "900", "message_id": "2" }),
    );
    assert_eq!(
        play(&mut one_shot("sounds/message1.mp3", 1.0), Some((900, 5))),
        (1, 0.5)
    );

    // Plugins off: Discord's command passes untouched.
    apply(&PhencordConfig {
        fake_nitro: cfg.fake_nitro.clone(),
        ..PhencordConfig::default()
    });
    assert_eq!(
        play(&mut one_shot("sounds/message1.mp3", 1.0), Some((900, 6))),
        (1, 1.0)
    );
}

#[test]
#[cfg_attr(
    any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ),
    ignore = "the one-shot layout of this client was checked"
)]
fn one_shot_sounds_pass_untouched_where_their_layout_was_not_checked() {
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("notificationVolume", "notificationVolume", json!(50.0));
    let _env = Env::with_plugins(&["notificationVolume", "onePingPerDM"], &mut cfg);
    publish(&ORIG_SOUND_CMD_SEND, fake_send as *const () as usize);
    publish(&ORIG_MESSAGE_ALERT, fake_alert as *const () as usize);

    // The one-shot is not read, so Discord gets it as it was; the ring is still scaled.
    assert_eq!(
        play(&mut one_shot("sounds/message1.mp3", 1.0), Some((900, 1))),
        (1, 1.0)
    );
    assert_eq!(play(&mut ring("call_ringing", 1.0), None), (0, 0.5));
}

#[test]
fn vc_double_click_holds_only_sidebar_row_joins() {
    let mut cfg = PhencordConfig::default();
    let _env = Env::with_plugins(&["vcDoubleClick"], &mut cfg);
    publish(&ORIG_VOICE_JOIN_GUARD, fake_guard as *const () as usize);
    publish(&ORIG_SELECT_CHANNEL, fake_select as *const () as usize);
    let p = std::ptr::null_mut::<c_void>();
    let row_click = |channel: u64, join: u8| {
        GUARD_RESULT.with(|r| r.set(None));
        // SAFETY: `ORIG_SELECT_CHANNEL` holds `fake_select`.
        unsafe { detour_select_channel(p, channel, join, p, p) };
        GUARD_RESULT.with(Cell::get).expect("guard ran")
    };

    // Joins started elsewhere (call buttons, keyboard, links) are never held.
    // SAFETY: `ORIG_VOICE_JOIN_GUARD` holds `fake_guard`.
    assert_eq!(unsafe { detour_voice_join_guard(p, 777, 0, p) }, 0);
    // A row click is held once, the second click right after it joins.
    assert_eq!(row_click(777, 1), 1);
    assert_eq!(row_click(777, 1), 0);
    // Selecting a row without joining is not a join click.
    assert_eq!(row_click(778, 0), 0);
    // SAFETY: as above.
    assert_eq!(unsafe { detour_voice_join_guard(p, 779, 0, p) }, 0);
}

#[test]
fn disable_call_idle_skips_the_afk_move() {
    let mut cfg = PhencordConfig::default();
    let _env = Env::with_plugins(&[], &mut cfg);
    publish(&ORIG_AFK_MOVE, fake_afk as *const () as usize);
    let run = || {
        AFK_RAN.with(|r| r.set(false));
        // SAFETY: `ORIG_AFK_MOVE` holds `fake_afk`, which ignores its arguments.
        unsafe { detour_afk_move(1, 2, 3, 4, 5, 6) };
        AFK_RAN.with(Cell::get)
    };
    assert!(run());
    cfg.plugins.insert("disableCallIdle".to_owned(), true);
    apply(&cfg);
    assert!(!run());
}

#[test]
fn streamer_mode_follows_own_stream_and_restores_only_its_own_change() {
    let mut cfg = PhencordConfig::default();
    let _env = Env::with_plugins(&["streamerModeOnStream"], &mut cfg);
    publish(&ORIG_VOICE_TICK, fake_tick as *const () as usize);
    publish(&STREAMER_GET_FN, fake_streamer_get as *const () as usize);
    publish(&STREAMER_SET_FN, fake_streamer_set as *const () as usize);
    let mut app_mem = [0u8; 8];
    let app = app_mem.as_mut_ptr().cast::<c_void>();
    let tick = || {
        // SAFETY: `ORIG_VOICE_TICK` and the streamer functions hold the fakes above.
        unsafe { detour_voice_tick(app) };
        STREAMER_ON.with(Cell::get)
    };
    STREAMER_ON.with(|s| s.set(false));
    STREAMER_SETS.with(|n| n.set(0));
    crate::plugins::dispatch_gateway_event("READY", &json!({ "user": { "id": "42" } }));
    let stream = |event: &str, key: &str| {
        crate::plugins::dispatch_gateway_event(event, &json!({ "stream_key": key }));
    };

    assert!(!tick());
    // Somebody else's stream changes nothing.
    stream("STREAM_CREATE", "guild:1:2:77");
    assert!(!tick());
    stream("STREAM_CREATE", "guild:1:2:42");
    assert!(tick());
    stream("STREAM_DELETE", "guild:1:2:42");
    assert!(!tick());
    assert_eq!(STREAMER_SETS.with(Cell::get), 2);

    // Already on before the stream: stays on after it.
    STREAMER_ON.with(|s| s.set(true));
    stream("STREAM_CREATE", "guild:1:2:42");
    assert!(tick());
    stream("STREAM_DELETE", "guild:1:2:42");
    assert!(tick());
    assert_eq!(STREAMER_SETS.with(Cell::get), 2);
}

#[test]
fn volume_booster_raises_the_volume_sent_to_the_voice_engine() {
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("volumeBooster", "multiplier", json!(3.0));
    let _env = Env::with_plugins(&["volumeBooster"], &mut cfg);
    publish(
        &ORIG_REMOTE_VOLUME,
        fake_remote_volume as *const () as usize,
    );
    let send = |volume: f32| {
        let mut sret = [0u8; 16];
        let user = b"110000000000000002";
        ENGINE_VOLUME.with(|v| v.set(None));
        // SAFETY: `ORIG_REMOTE_VOLUME` holds `fake_remote_volume`, which only records its arguments.
        unsafe {
            detour_remote_volume(
                sret.as_mut_ptr().cast(),
                user.as_ptr(),
                user.len(),
                1,
                volume,
            );
        }
        ENGINE_VOLUME.with(Cell::get).expect("command forwarded")
    };
    // Up to 100% nothing changes; Discord's 200% ceiling becomes 600% with the 3x multiplier.
    assert_eq!(send(80.0), (1, 80.0));
    assert_eq!(send(200.0), (1, 600.0));

    // With the plugin off the engine gets Discord's value untouched.
    let mut off = PhencordConfig::default();
    off.fake_nitro.enabled = crate::plugins::fakenitro::was_hooked_at_boot();
    apply(&off);
    assert_eq!(send(200.0), (1, 200.0));
}
