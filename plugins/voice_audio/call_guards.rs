use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec};

use super::shared::{DEFAULT_DOUBLE_CLICK_MS, DM_CALL_IDLE_TIMEOUT_SECS};

// ===========================================================================
// 3. DisableCallIdle (`disableCallIdle`)
// ===========================================================================

const DISABLE_CALL_IDLE_SPEC: PluginSpec = PluginSpec {
    id: "disableCallIdle",
    name: "DisableCallIdle",
    description: "Disables automatically getting kicked from a DM voice call after 3 minutes and being moved to an AFK voice channel.",
    authors: &["GibsonHF"],
    tags: &["Voice", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::CALL_IDLE,
    settings: &[],
};

static DISABLE_CALL_IDLE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Policy decision returned by `DisableCallIdle` for Discord's idle timers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallIdlePolicy {
    pub suppress_dm_disconnect: bool,
    pub suppress_afk_move: bool,
}

/// Evaluates the active `DisableCallIdle` policy.
#[allow(dead_code)]
pub fn call_idle_policy() -> CallIdlePolicy {
    let active = DISABLE_CALL_IDLE_ACTIVE.load(Ordering::Acquire);
    CallIdlePolicy {
        suppress_dm_disconnect: active,
        suppress_afk_move: active,
    }
}

/// Returns `true` if a DM call idle disconnect after `idle_secs` should proceed.
/// When `DisableCallIdle` is enabled, always returns `false`.
#[allow(dead_code)]
pub fn should_disconnect_idle_dm_call(idle_secs: u64) -> bool {
    if DISABLE_CALL_IDLE_ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    idle_secs >= DM_CALL_IDLE_TIMEOUT_SECS
}

/// Returns `true` if automatic AFK voice-channel move should proceed.
#[allow(dead_code)]
pub fn should_move_to_afk_channel() -> bool {
    !DISABLE_CALL_IDLE_ACTIVE.load(Ordering::Acquire)
}

pub(super) struct DisableCallIdlePlugin;

impl NativePlugin for DisableCallIdlePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &DISABLE_CALL_IDLE_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        DISABLE_CALL_IDLE_ACTIVE.store(true, Ordering::Release);
        log::debug!("voice_audio: disableCallIdle enabled");
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        DISABLE_CALL_IDLE_ACTIVE.store(false, Ordering::Release);
        ctx.clear_css();
        ctx.clear_semantic_tokens();
        log::debug!("voice_audio: disableCallIdle disabled");
    }
}

// ===========================================================================
// 10. VoiceChatDoubleClick (`vcDoubleClick`)
// ===========================================================================

const VC_DOUBLE_CLICK_SPEC: PluginSpec = PluginSpec {
    id: "vcDoubleClick",
    name: "VoiceChatDoubleClick",
    description: "Join voice chats via double click instead of single click",
    authors: &["GibsonHF"],
    tags: &["Voice"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::VOICE_JOIN,
    settings: &[],
};

/// Click gate requiring two clicks on the same voice channel within `threshold` before joining.
#[derive(Debug)]
pub struct VoiceDoubleClickGate {
    enabled: bool,
    threshold: Duration,
    last_click: Option<(String, Instant)>,
}

impl Default for VoiceDoubleClickGate {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold: Duration::from_millis(DEFAULT_DOUBLE_CLICK_MS),
            last_click: None,
        }
    }
}

#[allow(dead_code)]
impl VoiceDoubleClickGate {
    pub fn new(threshold: Duration) -> Self {
        Self {
            enabled: false,
            threshold,
            last_click: None,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.last_click = None;
        }
    }

    /// Registers a click on `channel_id` at `now`.
    /// Returns `true` if the voice join should proceed, `false` if blocked awaiting a second click.
    pub fn register_click_at(&mut self, channel_id: &str, now: Instant) -> bool {
        if !self.enabled {
            return true;
        }
        if let Some((ref prev_id, prev_time)) = self.last_click {
            if prev_id == channel_id {
                if let Some(delta) = now.checked_duration_since(prev_time) {
                    if delta <= self.threshold {
                        self.last_click = None;
                        return true;
                    }
                }
            }
        }
        self.last_click = Some((channel_id.to_owned(), now));
        false
    }
}

static VC_DOUBLE_CLICK_STATE: LazyLock<Mutex<VoiceDoubleClickGate>> =
    LazyLock::new(|| Mutex::new(VoiceDoubleClickGate::default()));

#[allow(dead_code)]
pub fn with_vc_double_click_gate<R>(f: impl FnOnce(&mut VoiceDoubleClickGate) -> R) -> R {
    let mut guard = VC_DOUBLE_CLICK_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    f(&mut guard)
}

/// Uses the double-click time of the operating system (`100..=2000` ms) for the gate.
pub fn set_double_click_threshold_ms(ms: u64) {
    with_vc_double_click_gate(|gate| gate.threshold = Duration::from_millis(ms.clamp(100, 2_000)));
}

/// Evaluates a click on voice channel `channel_id` against the double-click gate.
/// Invoked natively from `plugin_bus::detour_voice_join_guard`.
pub fn should_join_voice_channel_click(channel_id: &str) -> bool {
    with_vc_double_click_gate(|gate| gate.register_click_at(channel_id, Instant::now()))
}

pub(super) struct VcDoubleClickPlugin;

impl NativePlugin for VcDoubleClickPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &VC_DOUBLE_CLICK_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        with_vc_double_click_gate(|gate| gate.set_enabled(true));
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        with_vc_double_click_gate(|gate| gate.set_enabled(false));
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }
}
