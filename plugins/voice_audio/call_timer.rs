use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind, Ui,
    UiNode, UiTarget,
};

use super::shared::{MAX_VOICE_STATE_ENTRIES, json_id_str};

// ===========================================================================
// 2. CallTimer (`callTimer`)
// ===========================================================================

const CALL_TIMER_FORMAT_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "30d 23:00:42",
        value: "stopwatch",
    },
    SelectChoice {
        label: "30d 23h 00m 42s",
        value: "human",
    },
];

const CALL_TIMER_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "format",
        label: "Format",
        description: "The timer format. This can be any valid moment.js format",
        kind: SettingKind::Select {
            default: "stopwatch",
            options: CALL_TIMER_FORMAT_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "showInHoverCard",
        label: "Show In Hover Card",
        description: "Show how long a user has been connected when hovering over them in a voice channel",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
];

const CALL_TIMER_SPEC: PluginSpec = PluginSpec {
    id: "callTimer",
    name: "CallTimer",
    description: "Adds a timer to vcs",
    authors: &["GibsonHF"],
    tags: &["Voice", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::UI.0 | HookCaps::GATEWAY.0 | HookCaps::NOTIFICATIONS.0),
    settings: CALL_TIMER_SETTINGS,
};

/// Vencord `CallTimer` display formats.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CallTimerFormat {
    #[default]
    Stopwatch,
    Human,
}

impl CallTimerFormat {
    pub fn from_setting(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("human") {
            Self::Human
        } else {
            Self::Stopwatch
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stopwatch => "stopwatch",
            Self::Human => "human",
        }
    }
}

/// Active runtime settings snapshot for `CallTimer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallTimerConfig {
    pub format: CallTimerFormat,
    pub show_in_hover_card: bool,
    pub track_self: bool,
}

impl Default for CallTimerConfig {
    fn default() -> Self {
        Self {
            format: CallTimerFormat::Stopwatch,
            show_in_hover_card: true,
            track_self: true,
        }
    }
}

impl CallTimerConfig {
    pub fn from_ctx(ctx: &PluginContext<'_>) -> Self {
        Self {
            format: CallTimerFormat::from_setting(ctx.str("format")),
            show_in_hover_card: ctx.bool("showInHoverCard"),
            // Honor optional `trackSelf` config override while defaulting to `true` when unset.
            track_self: ctx.config.plugin_setting_bool(CALL_TIMER_SPEC.id, "trackSelf", true),
        }
    }
}

/// Formats an elapsed voice call duration in Vencord's `"stopwatch"` (`HH:MM:SS` / `Xd HH:MM:SS`)
/// or `"human"` (`1h 2m 3s` / `30d 23h 0m 42s`) format.
pub fn format_call_duration(elapsed: Duration, format: CallTimerFormat) -> String {
    let total_secs = elapsed.as_secs();
    let days = total_secs / 86_400;
    let hours = (total_secs % 86_400) / 3_600;
    let minutes = (total_secs % 3_600) / 60;
    let seconds = total_secs % 60;

    match format {
        CallTimerFormat::Stopwatch => {
            if days > 0 {
                format!("{days}d {hours:02}:{minutes:02}:{seconds:02}")
            } else if hours > 0 {
                format!("{hours:02}:{minutes:02}:{seconds:02}")
            } else {
                format!("{minutes:02}:{seconds:02}")
            }
        }
        CallTimerFormat::Human => {
            let mut parts = Vec::with_capacity(4);
            if days > 0 {
                parts.push(format!("{days}d"));
            }
            if hours > 0 || days > 0 {
                parts.push(format!("{hours}h"));
            }
            if minutes > 0 || hours > 0 || days > 0 {
                parts.push(format!("{minutes}m"));
            }
            parts.push(format!("{seconds}s"));
            parts.join(" ")
        }
    }
}

/// Stateful tracker for the active voice call start instant and per-user VC hover timers.
#[derive(Debug, Default)]
pub struct CallTimerTracker {
    enabled: bool,
    config: CallTimerConfig,
    active_call_start: Option<Instant>,
    active_channel_id: Option<String>,
    active_is_self: bool,
    user_join_times: BTreeMap<String, Instant>,
    user_join_order: VecDeque<String>,
}

#[allow(dead_code)]
impl CallTimerTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_enabled(&mut self, enabled: bool, config: CallTimerConfig) {
        self.enabled = enabled;
        self.config = config;
        if !enabled {
            self.active_call_start = None;
            self.active_channel_id = None;
            self.active_is_self = false;
            self.user_join_times.clear();
            self.user_join_order.clear();
        } else if self.active_is_self && !config.track_self {
            self.active_call_start = None;
            self.active_channel_id = None;
            self.active_is_self = false;
        }
    }

    pub fn config(&self) -> CallTimerConfig {
        self.config
    }

    /// Starts tracking a voice call at `now`, honoring `trackSelf`.
    /// Returns `true` if the call timer started, or `false` if skipped (`!enabled` or `!trackSelf` for self).
    pub fn start_call_at(
        &mut self,
        channel_id: impl Into<String>,
        is_self: bool,
        now: Instant,
    ) -> bool {
        if !self.enabled {
            return false;
        }
        if is_self && !self.config.track_self {
            return false;
        }
        self.active_call_start = Some(now);
        self.active_channel_id = Some(channel_id.into());
        self.active_is_self = is_self;
        true
    }

    /// Starts tracking a voice call using `Instant::now()`.
    pub fn start_call(&mut self, channel_id: impl Into<String>, is_self: bool) -> bool {
        self.start_call_at(channel_id, is_self, Instant::now())
    }

    /// Stops tracking the active call and returns its total elapsed duration at `now`.
    pub fn end_call_at(&mut self, now: Instant) -> Option<Duration> {
        let start = self.active_call_start.take()?;
        self.active_channel_id = None;
        self.active_is_self = false;
        Some(now.checked_duration_since(start).unwrap_or(Duration::ZERO))
    }

    pub fn end_call(&mut self) -> Option<Duration> {
        self.end_call_at(Instant::now())
    }

    pub fn active_channel_id(&self) -> Option<&str> {
        self.active_channel_id.as_deref()
    }

    pub fn elapsed_at(&self, now: Instant) -> Option<Duration> {
        let start = self.active_call_start?;
        Some(now.checked_duration_since(start).unwrap_or(Duration::ZERO))
    }

    pub fn format_active_at(&self, now: Instant) -> Option<String> {
        let elapsed = self.elapsed_at(now)?;
        Some(format_call_duration(elapsed, self.config.format))
    }

    pub fn record_user_join_at(&mut self, user_id: impl Into<String>, now: Instant) {
        if self.enabled {
            let key = user_id.into();
            if !self.user_join_times.contains_key(&key) {
                while self.user_join_times.len() >= MAX_VOICE_STATE_ENTRIES {
                    let Some(oldest) = self.user_join_order.pop_front() else {
                        break;
                    };
                    self.user_join_times.remove(&oldest);
                }
                self.user_join_order.push_back(key.clone());
            }
            self.user_join_times.insert(key, now);
        }
    }

    pub fn record_user_leave(&mut self, user_id: &str) {
        if self.user_join_times.remove(user_id).is_some() {
            if let Some(pos) = self.user_join_order.iter().position(|id| id == user_id) {
                self.user_join_order.remove(pos);
            }
        }
    }

    pub fn format_user_hover_at(&self, user_id: &str, now: Instant) -> Option<String> {
        if !self.enabled || !self.config.show_in_hover_card {
            return None;
        }
        let start = self.user_join_times.get(user_id).copied()?;
        let elapsed = now.checked_duration_since(start).unwrap_or(Duration::ZERO);
        Some(format_call_duration(elapsed, self.config.format))
    }
}

static CALL_TIMER_STATE: LazyLock<Mutex<CallTimerTracker>> =
    LazyLock::new(|| Mutex::new(CallTimerTracker::new()));

/// Accesses the global `CallTimerTracker` safely.
#[allow(dead_code)]
pub fn with_call_timer<R>(f: impl FnOnce(&mut CallTimerTracker) -> R) -> R {
    let mut guard = CALL_TIMER_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    f(&mut guard)
}

const VOICE_STATUS: UiTarget = UiTarget::Id("rtc-status");
const VOICE_PANEL: UiTarget = UiTarget::ParentOf(&VOICE_STATUS);
const TIMER_TARGETS: &[UiTarget] = &[VOICE_PANEL];

static TICKER_GENERATION: AtomicU64 = AtomicU64::new(0);

#[cfg(not(test))]
fn start_ticker() {
    let generation = TICKER_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let spawned = std::thread::Builder::new()
        .name("phencord-call-timer".to_owned())
        .spawn(move || {
            while TICKER_GENERATION.load(Ordering::SeqCst) == generation {
                std::thread::sleep(Duration::from_secs(1));
                if with_call_timer(|tracker| tracker.active_channel_id().is_some()) {
                    crate::ui_tap::request_refresh();
                }
            }
        });
    if spawned.is_err() {
        log::warn!("callTimer: could not start the refresh thread");
    }
}

#[cfg(test)]
fn start_ticker() {}

fn stop_ticker() {
    TICKER_GENERATION.fetch_add(1, Ordering::SeqCst);
}

pub(super) struct CallTimerPlugin;

impl NativePlugin for CallTimerPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &CALL_TIMER_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let cfg = CallTimerConfig::from_ctx(ctx);
        with_call_timer(|tracker| tracker.set_enabled(true, cfg));
        start_ticker();
        log::debug!(
            "voice_audio: callTimer enabled (format={}, hover={}, trackSelf={})",
            cfg.format.as_str(),
            cfg.show_in_hover_card,
            cfg.track_self
        );
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let cfg = CallTimerConfig::from_ctx(ctx);
        with_call_timer(|tracker| tracker.set_enabled(true, cfg));
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        stop_ticker();
        with_call_timer(|tracker| tracker.set_enabled(false, CallTimerConfig::default()));
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TIMER_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, _ctx: &PluginContext<'_>) {
        if node.target() != VOICE_PANEL {
            return;
        }
        let text = with_call_timer(|tracker| tracker.format_active_at(Instant::now()));
        if let Some(text) = text {
            node.push(&Ui::text(text).size(12.0).weight(600.0));
        }
    }

    fn on_gateway_event(&self, event: &str, data: &Value, ctx: &PluginContext<'_>) {
        match event {
            "VOICE_STATE_UPDATE" => track_voice_state(data, ctx),
            "VOICE_STATE_UPDATE_BATCH" => {
                for state in data
                    .get("voice_states")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    track_voice_state(state, ctx);
                }
            }
            _ => {}
        }
    }
}

fn track_voice_state(data: &Value, ctx: &PluginContext<'_>) {
    let Some(user_id) = json_id_str(data.get("user_id")) else {
        return;
    };
    let channel_id = json_id_str(data.get("channel_id"));
    let is_self = crate::plugins::api::current_user_id().map(|id| id.to_string()).as_deref()
        == Some(user_id.as_str());

    if is_self {
        let ended = with_call_timer(|tracker| match channel_id.as_deref() {
            Some(ch) => {
                if tracker.active_channel_id() != Some(ch) {
                    tracker.start_call(ch, true);
                }
                None
            }
            None => tracker.end_call().map(|d| (d, tracker.config().format)),
        });
        if let Some((elapsed, fmt)) = ended {
            let text = format_call_duration(elapsed, fmt);
            log::info!("callTimer: voice call ended after {text}");
            if elapsed >= Duration::from_secs(3) {
                ctx.notify("Call Ended", &format!("Voice call duration: {text}"));
            }
        }
    } else {
        with_call_timer(|tracker| {
            if let Some(ch) = channel_id.as_deref() {
                if tracker.active_channel_id() == Some(ch) {
                    tracker.record_user_join_at(user_id, Instant::now());
                } else {
                    tracker.record_user_leave(&user_id);
                }
            } else {
                tracker.record_user_leave(&user_id);
            }
        });
    }
}
