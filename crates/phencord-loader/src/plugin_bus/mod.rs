//! Shared lazy native hook bus for Discord Phoenix's message JSON pipeline.
//!
//! Owns the 6 allocator-safe Discord message serialization/deserialization hooks:
//! - Outgoing messages (`create_msg`, `sched_msg`, `parse_json`)
//! - Edited messages (`edit_msg`, `json_str`)
//! - Incoming messages (`from_str_message`)
//!
//! **Strict lazy loading invariant:** calling [`init`] only stores resolved RVAs and attaches
//! **zero** inline hooks. Individual hook pairs are attached on demand via [`ensure_caps`] only
//! when at least one enabled plugin (including `FakeNitro`) requires that capability.

#[forbid(unsafe_code)]
mod alert_queue;
mod audio_voice;
pub(crate) mod avatar_zoom;
pub(crate) mod better_folders;
mod client_actions;
pub(crate) mod composer_hooks;
mod double_click;
pub(crate) mod friend_rows;
pub(crate) mod ghost_keep;
pub(crate) mod hidden_channels;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod ghost_persist;
mod install;
mod install_plugin_hooks;
pub(crate) mod invites_paused;
mod mac_notifications;
mod message_gates;
mod upload_report;
mod upload_spawn;
mod messages;
mod gateway;
mod presence;
mod presence_loop;
pub(crate) mod profile_theme;
#[forbid(unsafe_code)]
mod retry;
pub(crate) mod telemetry;
#[cfg(test)]
mod tests_detours;
#[cfg(test)]
mod tests_gateway;
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests_gateway_mid;
#[cfg(test)]
mod tests_mac_notifications;
#[cfg(test)]
mod tests_startup;
mod wave2_ui;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use phencord_sigscan::{FakeNitroSigs, PluginHookSigs};

use crate::plugins::api::HookCaps;

#[allow(unused_imports)]
pub use audio_voice::{apply_volume_booster, process_sound_play};
pub(crate) use audio_voice::experiments_page_flags;
pub use install::ensure_caps;
#[cfg(test)]
pub use tests_gateway::observe_ready_for_tests;
#[allow(unused_imports)]
pub use messages::{
    dispatch_edit_content, dispatch_forum_post_json, dispatch_incoming_json, dispatch_outgoing_json,
};
#[allow(unused_imports)]
pub use gateway::is_observed_gateway_event;
#[allow(unused_imports)]
pub use presence::{os_idle_duration_ms, outgoing_activity_flags, transform_outbound_presence_status};
pub use presence_loop::request_presence_publish;

pub(super) struct BusTargets {
    pub(super) base_live: usize,
    pub(super) sigs: FakeNitroSigs,
}

pub(super) struct PluginHookTargets {
    pub(super) base_live: usize,
    pub(super) sigs: PluginHookSigs,
}

pub(super) static TARGETS: LazyLock<Mutex<Option<BusTargets>>> = LazyLock::new(|| Mutex::new(None));
pub(super) static PLUGIN_HOOK_TARGETS: LazyLock<Mutex<Option<PluginHookTargets>>> =
    LazyLock::new(|| Mutex::new(None));
pub(super) static ATTACH_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
pub(super) static ATTACHED_CAPS: AtomicU32 = AtomicU32::new(0);

// Fast-path subscriber presence flags so unhooked/unsubscribed paths cost one relaxed atomic load.
pub(super) static ACTIVE_OUTGOING: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_EDIT: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_INCOMING: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_TYPING: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_SOUND: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_VOICE_VOLUME: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_CALL_IDLE: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_GATEWAY: AtomicBool = AtomicBool::new(false);
/// An enabled plugin reads incoming messages: the Gateway observer keeps the `READY` accounts.
pub(super) static ACTIVE_ACCOUNTS: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_VOICE_JOIN: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_EXPERIMENTS: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_PRESENCE: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_EXPAND_ROLES: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_LOADING_QUOTES: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_NO_MOSAIC: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_MESSAGE_ALERT: AtomicBool = AtomicBool::new(false);
pub(super) static ACTIVE_STREAMER_MODE: AtomicBool = AtomicBool::new(false);

// Shared message pipeline & native plugin trampolines.
pub(super) static ORIG_CREATE_MSG_TO_VALUE: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_SCHED_MSG_TO_VALUE: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_PARSE_JSON_VALUE: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_EDIT_MSG_POLL: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_JSON_STR_TO_VALUE: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_FROM_STR_MESSAGE: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_TRIGGER_TYPING: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_SOUND_CMD_SEND: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_REMOTE_VOLUME: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_MESSAGE_ALERT: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_AFK_MOVE: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_AFK_DISCONNECT: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_SELECT_CHANNEL: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_VOICE_TICK: AtomicUsize = AtomicUsize::new(0);
pub(super) static STREAMER_SET_FN: AtomicUsize = AtomicUsize::new(0);
pub(super) static STREAMER_GET_FN: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_CALL_IDLE_POLL: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_GATEWAY_DISPATCH: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_VOICE_JOIN_GUARD: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_PRESENCE_UPDATE: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_EXPAND_ROLES: AtomicUsize = AtomicUsize::new(0);
pub(super) static TYPING_DOTS_ANIM_PATCHED: AtomicBool = AtomicBool::new(false);
pub(super) static TYPING_DOTS_LEAF_ANIM_PATCHED: AtomicBool = AtomicBool::new(false);
pub(super) static ORIG_TRANSLATE_I18N: AtomicUsize = AtomicUsize::new(0);
pub(super) static LOADING_QUOTE_BRANCH_PATCHED: AtomicBool = AtomicBool::new(false);
pub(super) static ORIG_MOSAIC_LAYOUT: AtomicUsize = AtomicUsize::new(0);
pub(super) static MOSAIC_SINGLE_ROW_FN: AtomicUsize = AtomicUsize::new(0);
pub(super) static MOSAIC_ROW_GROW_FN: AtomicUsize = AtomicUsize::new(0);
pub(super) static DISCORD_ALLOC_FN: AtomicUsize = AtomicUsize::new(0);
pub(super) static DISCORD_DEALLOC_FN: AtomicUsize = AtomicUsize::new(0);

/// Publishes Discord's `__rust_alloc` and `__rust_dealloc` for `plugin_bus` fallbacks when small
/// builder helpers (`String::from`, `build_single_item_row`) are inlined (`2.0.101686+`).
///
/// # Safety
/// Both addresses must be Discord's verified `__rust_alloc(size, align) -> *mut u8` and
/// `__rust_dealloc(ptr, size, align)` in the live process image.
pub unsafe fn set_discord_allocator(alloc: usize, dealloc: usize) {
    DISCORD_ALLOC_FN.store(alloc, Ordering::Release);
    DISCORD_DEALLOC_FN.store(dealloc, Ordering::Release);
}

pub(super) fn discord_alloc(size: usize, align: usize) -> Option<*mut u8> {
    let f = DISCORD_ALLOC_FN.load(Ordering::Acquire);
    if f == 0 || size == 0 {
        return None;
    }
    // SAFETY: `f` is Discord's verified `__rust_alloc`.
    let p = unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(usize, usize) -> *mut u8>(f)(size, align) };
    (!p.is_null()).then_some(p)
}

pub(super) unsafe fn discord_dealloc(ptr: *mut u8, size: usize, align: usize) {
    let f = DISCORD_DEALLOC_FN.load(Ordering::Acquire);
    if f != 0 && !ptr.is_null() {
        // SAFETY: `f` is Discord's verified `__rust_dealloc`; caller guarantees matching layout.
        unsafe {
            std::mem::transmute::<usize, unsafe extern "C" fn(*mut u8, usize, usize)>(f)(ptr, size, align);
        }
    }
}

pub(crate) fn is_experiments_active() -> bool {
    ACTIVE_EXPERIMENTS.load(Ordering::Relaxed)
}

/// Records the live process base and located RVAs without attaching any hooks yet.
///
/// # Safety
/// `base_live` must be the live base VA of the current Discord Phoenix process image and
/// every `Some(rva)` in `sigs` must point to the matching host function entry in that image.
pub unsafe fn init(base_live: usize, sigs: &FakeNitroSigs) {
    let mut guard = TARGETS.lock().unwrap_or_else(PoisonError::into_inner);
    *guard = Some(BusTargets {
        base_live,
        sigs: sigs.clone(),
    });
}

/// Records located sound/voice/call/Gateway RVAs WITHOUT attaching any hooks yet (strictly lazy).
///
/// # Safety
/// `base_live` must be the live base VA of the current Discord Phoenix process image and
/// every RVA / `CodePatch` in `sigs` must point to a validated target in that image.
pub unsafe fn init_plugin_hooks(base_live: usize, sigs: &PluginHookSigs) {
    let mut guard = PLUGIN_HOOK_TARGETS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    *guard = Some(PluginHookTargets {
        base_live,
        sigs: sigs.clone(),
    });
}

/// Returns the bitmask of native hook capabilities currently attached in RAM.
#[cfg_attr(not(test), allow(dead_code))]
pub fn attached_caps() -> HookCaps {
    HookCaps(ATTACHED_CAPS.load(Ordering::Acquire))
}

/// Updates fast-path subscriber booleans whenever the active plugin set changes.
pub fn set_active_caps(caps: HookCaps) {
    ACTIVE_OUTGOING.store(caps.contains(HookCaps::OUTGOING_MESSAGE), Ordering::Release);
    ACTIVE_EDIT.store(caps.contains(HookCaps::EDIT_MESSAGE), Ordering::Release);
    ACTIVE_INCOMING.store(caps.contains(HookCaps::INCOMING_MESSAGE), Ordering::Release);
    ACTIVE_TYPING.store(caps.contains(HookCaps::TYPING), Ordering::Release);
    ACTIVE_SOUND.store(caps.contains(HookCaps::SOUND), Ordering::Release);
    ACTIVE_VOICE_VOLUME.store(caps.contains(HookCaps::VOICE_VOLUME), Ordering::Release);
    ACTIVE_CALL_IDLE.store(caps.contains(HookCaps::CALL_IDLE), Ordering::Release);
    ACTIVE_GATEWAY.store(caps.contains(HookCaps::GATEWAY), Ordering::Release);
    ACTIVE_VOICE_JOIN.store(caps.contains(HookCaps::VOICE_JOIN), Ordering::Release);
    ACTIVE_EXPERIMENTS.store(caps.contains(HookCaps::EXPERIMENTS), Ordering::Release);
    ACTIVE_PRESENCE.store(caps.contains(HookCaps::PRESENCE), Ordering::Release);
    ACTIVE_EXPAND_ROLES.store(caps.contains(HookCaps::EXPAND_ROLES), Ordering::Release);
    ACTIVE_LOADING_QUOTES.store(caps.contains(HookCaps::LOADING_QUOTES), Ordering::Release);
    ACTIVE_NO_MOSAIC.store(caps.contains(HookCaps::NO_MOSAIC), Ordering::Release);
    let msg_alert_active = caps.contains(HookCaps::MESSAGE_ALERT);
    ACTIVE_MESSAGE_ALERT.store(msg_alert_active, Ordering::Release);
    if !msg_alert_active {
        alert_queue::clear_message_alerts();
    }
    ACTIVE_STREAMER_MODE.store(caps.contains(HookCaps::STREAMER_MODE), Ordering::Release);
    message_gates::ACTIVE_CLIENT_GATES.store(
        caps.contains(HookCaps::CLIENT_GATES),
        Ordering::Release,
    );
}

#[cfg(test)]
pub fn reset_for_tests() {
    set_active_caps(HookCaps::NONE);
    ACTIVE_ACCOUNTS.store(false, Ordering::Release);
}
