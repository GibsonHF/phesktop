//! Detours of the client functions behind the sound, voice and streamer mode plugins.

use std::cell::Cell;
use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::Ordering;

use super::alert_queue::{record_message_alert, take_message_alert as take_queued_message_alert};
use super::{
    ACTIVE_CALL_IDLE, ACTIVE_MESSAGE_ALERT, ACTIVE_STREAMER_MODE, ACTIVE_VOICE_JOIN,
    ORIG_AFK_DISCONNECT, ORIG_AFK_MOVE, ORIG_MESSAGE_ALERT, ORIG_SELECT_CHANNEL, ORIG_VOICE_TICK,
    STREAMER_GET_FN, STREAMER_SET_FN,
};

thread_local! {
    /// Set while a click on a channel row in the sidebar selects the channel with `join`.
    static ROW_CLICK_JOIN: Cell<bool> = const { Cell::new(false) };
}

/// Takes the oldest unexpired channel and message alert built recently (cross-thread FIFO).
pub(super) fn take_message_alert() -> Option<(u64, u64)> {
    take_queued_message_alert()
}

/// Whether the voice join being checked on this thread comes from a sidebar channel row click.
pub(super) fn is_row_click_join() -> bool {
    ROW_CLICK_JOIN.with(Cell::get)
}

/// `message_alert(sret, client, channel_id, message_id, prefs, focused) -> sret` decides the sound
/// and the toast of one incoming message; its caller plays the sound right after on this thread.
pub(super) unsafe extern "C" fn detour_message_alert(
    sret: *mut c_void,
    client: *mut c_void,
    channel_id: u64,
    message_id: u64,
    prefs: *mut c_void,
    focused: u8,
) -> *mut c_void {
    let tramp = ORIG_MESSAGE_ALERT.load(Ordering::Acquire);
    // SAFETY: `ORIG_MESSAGE_ALERT` was published by `attach_sret_into` for `message_alert` before
    // the detour could run, so `tramp` is its trampoline.
    let orig: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        u64,
        u64,
        *mut c_void,
        u8,
    ) -> *mut c_void = unsafe { std::mem::transmute(tramp) };
    if ACTIVE_MESSAGE_ALERT.load(Ordering::Relaxed) {
        record_message_alert(channel_id, message_id);
    }
    // SAFETY: Forwarding the original host arguments to the trampoline.
    unsafe { orig(sret, client, channel_id, message_id, prefs, focused) }
}

type AfkFn = unsafe extern "C" fn(usize, usize, usize, usize, usize, usize);

/// Runs the AFK move or AFK disconnect body unless `DisableCallIdle` is active. Both return nothing
/// and take at most four arguments; the two extra words only pass through whatever the caller had.
unsafe fn afk_body(slot: &std::sync::atomic::AtomicUsize, args: [usize; 6]) {
    if ACTIVE_CALL_IDLE.load(Ordering::Relaxed)
        && crate::plugins::voice_audio::call_idle_policy().suppress_afk_move
    {
        return;
    }
    let tramp = slot.load(Ordering::Acquire);
    // SAFETY: `slot` holds the trampoline published by `attach_into` for this AFK body.
    let orig: AfkFn = unsafe { std::mem::transmute(tramp) };
    let [a, b, c, d, e, f] = args;
    // SAFETY: Forwarding the original host arguments to the trampoline.
    unsafe { orig(a, b, c, d, e, f) }
}

/// `afk_move(client, channel_id)` moves an idle user to the AFK channel of the server.
pub(super) unsafe extern "C" fn detour_afk_move(
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
) {
    // SAFETY: Same contract as the hooked function.
    unsafe { afk_body(&ORIG_AFK_MOVE, [a, b, c, d, e, f]) }
}

/// `afk_disconnect(client, channel_id, flag, channel_id)` drops an idle user from voice.
pub(super) unsafe extern "C" fn detour_afk_disconnect(
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
) {
    // SAFETY: Same contract as the hooked function.
    unsafe { afk_body(&ORIG_AFK_DISCONNECT, [a, b, c, d, e, f]) }
}

/// `select_channel(this, channel_id, join, window, app)`; `join` is set only by a click on a
/// channel row in the sidebar, which then runs the voice join (and its guard) synchronously.
pub(super) unsafe extern "C" fn detour_select_channel(
    this: *mut c_void,
    channel_id: u64,
    join: u8,
    window: *mut c_void,
    app: *mut c_void,
) {
    if super::hidden_channels::blocks_selection(channel_id) {
        return;
    }
    let tramp = ORIG_SELECT_CHANNEL.load(Ordering::Acquire);
    // SAFETY: `ORIG_SELECT_CHANNEL` was published by `attach_into` for `select_channel`.
    let orig: unsafe extern "C" fn(*mut c_void, u64, u8, *mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(tramp) };
    let row_click = join != 0 && ACTIVE_VOICE_JOIN.load(Ordering::Relaxed);
    let outer = ROW_CLICK_JOIN.with(|c| c.replace(row_click));
    // SAFETY: Forwarding the original host arguments to the trampoline.
    unsafe { orig(this, channel_id, join, window, app) };
    ROW_CLICK_JOIN.with(|c| c.set(outer));
}

/// `check_voice_sounds(app)` runs on the UI thread inside an app update after every voice event,
/// which is where a pending streamer mode change can call Discord's own setter.
pub(super) unsafe extern "C" fn detour_voice_tick(app: *mut c_void) {
    let tramp = ORIG_VOICE_TICK.load(Ordering::Acquire);
    // SAFETY: `ORIG_VOICE_TICK` was published by `attach_into` for `check_voice_sounds`.
    let orig: unsafe extern "C" fn(*mut c_void) = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding the original host argument to the trampoline.
    unsafe { orig(app) };
    if !ACTIVE_STREAMER_MODE.load(Ordering::Relaxed) || app.is_null() {
        return;
    }
    let set = STREAMER_SET_FN.load(Ordering::Acquire);
    let get = STREAMER_GET_FN.load(Ordering::Acquire);
    if set == 0 || get == 0 {
        return;
    }
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        crate::plugins::voice_audio::apply_streamer_mode_request(|enable| {
            // SAFETY: `get`/`set` are Discord's `streamer_mode_enabled(app) -> bool` and
            // `set_streamer_mode(enabled, automatic, app)`, called with the `&mut App` this UI
            // callback received while its update is still running.
            unsafe {
                let get: unsafe extern "C" fn(*mut c_void) -> u8 = std::mem::transmute(get);
                let was_on = get(app) & 1 != 0;
                if was_on != enable {
                    let set: unsafe extern "C" fn(u8, u8, *mut c_void) = std::mem::transmute(set);
                    set(u8::from(enable), 0, app);
                }
                was_on
            }
        });
    }));
}
