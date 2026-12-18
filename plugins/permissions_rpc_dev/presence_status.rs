//! AutoDNDWhilePlaying and CustomIdle plugins.

use std::sync::{LazyLock, RwLock};

use serde_json::{json, Value};

use crate::plugins::api::actions::{self, Status};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
};

// ============================================================================
// 2. AutoDNDWhilePlaying
// ============================================================================

const AUTO_DND_STATUS_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Online",
        value: "online",
    },
    SelectChoice {
        label: "Idle",
        value: "idle",
    },
    SelectChoice {
        label: "Do Not Disturb",
        value: "dnd",
    },
    SelectChoice {
        label: "Invisible",
        value: "invisible",
    },
];

const AUTO_DND_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "statusToSet",
    label: "Status To Set",
    description: "Status to set while playing a game",
    kind: SettingKind::Select {
        default: "dnd",
        options: AUTO_DND_STATUS_OPTIONS,
    },
    requires_restart: false,
}];

const AUTO_DND_SPEC: PluginSpec = PluginSpec {
    id: "autoDndWhilePlaying.discordDesktop",
    name: "AutoDNDWhilePlaying",
    description: "Automatically updates your online status (online, idle, dnd) when launching games",
    authors: &["GibsonHF"],
    tags: &["Activity", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::PRESENCE
        .union(HookCaps::GATEWAY)
        .union(HookCaps::LOCAL_STORE),
    settings: AUTO_DND_SETTINGS,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutoDndState {
    pub enabled: bool,
    pub target_status: String,
    pub known_status: Option<String>,
    pub saved_status: Option<String>,
    pub active_status: String,
    pub playing: bool,
    pub running_games: Vec<String>,
}

static AUTO_DND_STATE: LazyLock<RwLock<AutoDndState>> =
    LazyLock::new(|| RwLock::new(AutoDndState::default()));

fn status_name_to_code(name: &str) -> u8 {
    match name {
        "online" => 0,
        "idle" => 1,
        "dnd" => 2,
        "invisible" => 3,
        _ => 2,
    }
}

fn status_from_code(code: u8) -> Option<Status> {
    match code {
        0 => Some(Status::Online),
        1 => Some(Status::Idle),
        2 => Some(Status::Dnd),
        3 => Some(Status::Invisible),
        _ => None,
    }
}

/// Evaluates `AutoDNDWhilePlaying` for an outbound Gateway `PresenceUpdate`.
/// Returns `Some(status_code)` when a game activity is present and status should be overridden.
pub fn auto_dnd_status_override(has_playing_game: bool, current_status: u8) -> Option<u8> {
    if !has_playing_game || current_status == 3 || current_status == 4 {
        return None;
    }
    let st = AUTO_DND_STATE.read().ok()?;
    if !st.enabled {
        return None;
    }
    Some(status_name_to_code(&st.target_status))
}

/// Called from `plugin_bus/presence.rs` whenever Discord composes an outbound presence update.
/// Posts `actions::set_status` as a UI-thread job on game start/end (never calls `pick_status`
/// synchronously inside the presence hook).
pub fn auto_dnd_on_presence_game(has_playing_game: bool, raw_status_code: u8) {
    let status_to_post: Option<Status> = {
        let Ok(mut st) = AUTO_DND_STATE.write() else {
            return;
        };
        if !st.enabled {
            return;
        }
        if has_playing_game && !st.playing {
            st.playing = true;
            let pre_game = st
                .known_status
                .as_deref()
                .and_then(Status::from_name)
                .or_else(|| status_from_code(raw_status_code))
                .unwrap_or(Status::Online);
            let target = Status::from_name(&st.target_status).unwrap_or(Status::Dnd);
            if pre_game == Status::Invisible || pre_game == target {
                st.saved_status = None;
                None
            } else {
                st.saved_status = Some(pre_game.as_str().to_owned());
                st.active_status = target.as_str().to_owned();
                Some(target)
            }
        } else if !has_playing_game && st.playing {
            st.playing = false;
            st.saved_status.take().and_then(|prev| {
                st.active_status = prev.clone();
                Status::from_name(&prev)
            })
        } else {
            None
        }
    };

    if let Some(next) = status_to_post {
        crate::actions::with_plugin_scope("autoDndWhilePlaying.discordDesktop", || {
            let _ = actions::set_status(next, None);
        });
    }
}

/// Extracts the user's current session status from `READY.sessions` or `SESSIONS_REPLACE`,
/// ignoring the synthetic `"all"` aggregate session entry.
fn extract_session_status(sessions: &[Value]) -> Option<&'static str> {
    let mut fallback = None;
    for item in sessions {
        let sid = item
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if sid.eq_ignore_ascii_case("all") {
            continue;
        }
        let Some(status) = item
            .get("status")
            .and_then(Value::as_str)
            .and_then(Status::from_name)
            .map(Status::as_str)
        else {
            continue;
        };
        let is_desktop = item
            .get("client_info")
            .and_then(|c| c.get("client"))
            .and_then(Value::as_str)
            .is_some_and(|c| c.eq_ignore_ascii_case("desktop"));
        if is_desktop {
            return Some(status);
        }
        if fallback.is_none() {
            fallback = Some(status);
        }
    }
    fallback
}

/// Normalizes a Discord online status string to one of `online`, `idle`, `dnd`, `invisible`.
pub fn normalize_online_status(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "online" => "online",
        "idle" => "idle",
        "invisible" => "invisible",
        _ => "dnd",
    }
}

/// Computes the next client status and saved pre-game status when running games change.
pub fn resolve_auto_dnd_transition(
    running_games: &[&str],
    current_status: &str,
    saved_status: Option<&str>,
    target_status: &str,
) -> (String, Option<String>) {
    let target = normalize_online_status(target_status);
    let current = normalize_online_status(current_status);
    let has_games = running_games.iter().any(|g| !g.trim().is_empty());

    if has_games {
        let preserved = saved_status
            .map(normalize_online_status)
            .unwrap_or(current)
            .to_owned();
        (target.to_owned(), Some(preserved))
    } else if let Some(prev) = saved_status {
        (normalize_online_status(prev).to_owned(), None)
    } else {
        (current.to_owned(), None)
    }
}

pub(super) struct AutoDndWhilePlayingPlugin;

impl NativePlugin for AutoDndWhilePlayingPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &AUTO_DND_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let target = normalize_online_status(ctx.str("statusToSet"));
        if let Ok(mut st) = AUTO_DND_STATE.write() {
            st.enabled = true;
            st.target_status = target.to_owned();
            st.active_status = target.to_owned();
            st.playing = false;
            st.saved_status = None;
        }
        ctx.save_store(&json!({ "statusToSet": target }));
        crate::plugin_bus::request_presence_publish();
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let target = normalize_online_status(ctx.str("statusToSet"));
        let update_live = {
            let Ok(mut st) = AUTO_DND_STATE.write() else {
                return;
            };
            st.target_status = target.to_owned();
            if st.playing && st.saved_status.is_some() {
                st.active_status = target.to_owned();
                Status::from_name(target)
            } else {
                None
            }
        };
        ctx.save_store(&json!({ "statusToSet": target }));
        if let Some(s) = update_live {
            let _ = actions::set_status(s, None);
        }
        crate::plugin_bus::request_presence_publish();
    }

    fn on_gateway_event(&self, event: &str, data: &Value, _ctx: &PluginContext<'_>) {
        let sessions = match event {
            "READY" => data.get("sessions").and_then(Value::as_array),
            "SESSIONS_REPLACE" => data.as_array(),
            _ => None,
        };
        let Some(items) = sessions else {
            return;
        };
        let Some(status) = extract_session_status(items) else {
            return;
        };
        if let Ok(mut st) = AUTO_DND_STATE.write() {
            if st.enabled && !st.playing {
                st.known_status = Some(status.to_owned());
            }
        }
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        let restore = if let Ok(mut st) = AUTO_DND_STATE.write() {
            st.enabled = false;
            st.playing = false;
            st.known_status = None;
            st.running_games.clear();
            st.saved_status.take().and_then(|prev| {
                st.active_status = prev.clone();
                Status::from_name(&prev)
            })
        } else {
            None
        };
        if let Some(prev) = restore {
            // Use unowned teardown restoration so `drop_plugin_jobs` immediately after
            // `on_disable` does not cancel restoring the user's pre-game status.
            let _ = actions::restore_status_on_disable(prev);
        }
        ctx.clear_css();
        crate::plugin_bus::request_presence_publish();
    }
}

// ============================================================================
// 7. CustomIdle
// ============================================================================

const CUSTOM_IDLE_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "idleTimeout",
    label: "Idle Timeout",
    description: "Minutes before Discord goes idle (0 to disable auto-idle)",
    kind: SettingKind::Number {
        default: 10.0,
        min: 0.0,
        max: 1440.0,
        step: 1.0,
        unit: "min",
    },
    requires_restart: false,
}];

const CUSTOM_IDLE_SPEC: PluginSpec = PluginSpec {
    id: "customIdle",
    name: "CustomIdle",
    description: "Allows you to set the time before Discord goes idle (or disable auto-idle)",
    authors: &["GibsonHF"],
    tags: &["Activity", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::PRESENCE.union(HookCaps::LOCAL_STORE),
    settings: CUSTOM_IDLE_SETTINGS,
};

static ACTIVE_CUSTOM_IDLE: LazyLock<RwLock<Option<IdlePolicy>>> =
    LazyLock::new(|| RwLock::new(None));

/// Returns the active `CustomIdle` policy if enabled, or `None` when disabled.
pub fn active_custom_idle_policy() -> Option<IdlePolicy> {
    ACTIVE_CUSTOM_IDLE.read().ok().and_then(|g| *g)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdlePolicy {
    /// `None` means auto-idle is disabled (`idleTimeout == 0`).
    pub timeout_ms: Option<u64>,
}

/// Computes the active idle timeout policy from `CustomIdle` settings.
pub fn custom_idle_policy(ctx: &PluginContext<'_>) -> IdlePolicy {
    let minutes = ctx.f64("idleTimeout").max(0.0).round() as u64;
    let timeout_ms = if minutes == 0 {
        None
    } else {
        Some(minutes.saturating_mul(60_000))
    };
    IdlePolicy { timeout_ms }
}

pub(super) struct CustomIdlePlugin;

impl NativePlugin for CustomIdlePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &CUSTOM_IDLE_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let policy = custom_idle_policy(ctx);
        if let Ok(mut g) = ACTIVE_CUSTOM_IDLE.write() {
            *g = Some(policy);
        }
        ctx.save_store(&json!({ "timeoutMs": policy.timeout_ms }));
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.on_enable(ctx);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        if let Ok(mut g) = ACTIVE_CUSTOM_IDLE.write() {
            *g = None;
        }
    }
}
