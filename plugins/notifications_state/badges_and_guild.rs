//! MutedServersActivityBadge, NewGuildSettings, NoDevtoolsWarning, and NoSystemBadge plugins.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::Value;

use crate::plugins::api::actions::{self, Method};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
};

use super::helpers::read_select_u8;

// ---------------------------------------------------------------------------
// 6. MutedServersActivityBadge
// ---------------------------------------------------------------------------

pub static MUTED_SERVERS_ACTIVITY_BADGE_SPEC: PluginSpec = PluginSpec {
    id: "mutedServersActivityBadge",
    name: "MutedServersActivityBadge",
    description: "Keeps the servers activity badge visible even when server is muted.",
    authors: &["GibsonHF"],
    tags: &["Servers", "Appearance", "Activity", "Voice"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

static MUTED_SERVERS_ACTIVITY_BADGE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Returns whether a server icon's voice/activity badge should be rendered.
pub fn should_show_guild_activity_badge(is_guild_muted: bool, has_activity: bool) -> bool {
    if !has_activity {
        return false;
    }
    !is_guild_muted || MUTED_SERVERS_ACTIVITY_BADGE_ACTIVE.load(Ordering::Acquire)
}

pub(super) struct MutedServersActivityBadgePlugin;

impl NativePlugin for MutedServersActivityBadgePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MUTED_SERVERS_ACTIVITY_BADGE_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        MUTED_SERVERS_ACTIVITY_BADGE_ACTIVE.store(true, Ordering::Release);
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        MUTED_SERVERS_ACTIVITY_BADGE_ACTIVE.store(false, Ordering::Release);
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "/* Phencord: MutedServersActivityBadge */\n\
             [class*=\"listItem\"] [class*=\"upperBadge\"] [class*=\"iconBadge\"] {\n\
               display: flex !important;\n\
               opacity: 1 !important;\n\
               visibility: visible !important;\n\
             }\n"
            .to_owned(),
        )
    }
}

// ---------------------------------------------------------------------------
// 7. NewGuildSettings
// ---------------------------------------------------------------------------

static NEW_GUILD_MESSAGES_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "All messages",
        value: "0",
    },
    SelectChoice {
        label: "Only @mentions",
        value: "1",
    },
    SelectChoice {
        label: "Nothing",
        value: "2",
    },
    SelectChoice {
        label: "Server default",
        value: "3",
    },
];

static NEW_GUILD_SETTINGS_DEFS: &[SettingDef] = &[
    SettingDef {
        key: "guild",
        label: "Guild",
        description: "Mute Guild automatically",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "messages",
        label: "Messages",
        description: "Server Notification Settings",
        kind: SettingKind::Select {
            default: "3",
            options: NEW_GUILD_MESSAGES_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "everyone",
        label: "Everyone",
        description: "Suppress @everyone and @here",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "role",
        label: "Role",
        description: "Suppress All Role @mentions",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "highlights",
        label: "Highlights",
        description: "Suppress Highlights automatically",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "events",
        label: "Events",
        description: "Mute New Events automatically",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "showAllChannels",
        label: "Show All Channels",
        description: "Show all channels automatically",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

pub static NEW_GUILD_SETTINGS_SPEC: PluginSpec = PluginSpec {
    id: "newGuildSettings",
    name: "NewGuildSettings",
    description: "Automatically mute new servers and change various other settings upon joining",
    authors: &["GibsonHF"],
    tags: &["Servers", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::GATEWAY.0 | HookCaps::NOTIFICATIONS.0),
    settings: NEW_GUILD_SETTINGS_DEFS,
};

/// Discord `UserGuildSettings` flag bit disabling opt-in channels (shows all channels).
const USER_GUILD_SETTINGS_SHOW_ALL_CHANNELS_FLAG: u64 = 1 << 14;

/// Builds the Discord `PATCH /users/@me/guilds/{guild_id}/settings` payload applied when joining
/// a new server, honoring all 7 `NewGuildSettings` options.
pub fn build_new_guild_settings_payload(ctx: &PluginContext<'_>) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("muted".to_owned(), Value::Bool(ctx.bool("guild")));
    obj.insert(
        "suppress_everyone".to_owned(),
        Value::Bool(ctx.bool("everyone")),
    );
    obj.insert("suppress_roles".to_owned(), Value::Bool(ctx.bool("role")));
    obj.insert(
        "mute_scheduled_events".to_owned(),
        Value::Bool(ctx.bool("events")),
    );
    obj.insert(
        "notify_highlights".to_owned(),
        Value::from(if ctx.bool("highlights") { 1u8 } else { 0u8 }),
    );

    let msg_level = read_select_u8(ctx, "messages", 3);
    if msg_level <= 2 {
        obj.insert("message_notifications".to_owned(), Value::from(msg_level));
    }

    if ctx.bool("showAllChannels") {
        obj.insert(
            "flags".to_owned(),
            Value::from(USER_GUILD_SETTINGS_SHOW_ALL_CHANNELS_FLAG),
        );
    }

    Value::Object(obj)
}

static NEW_GUILD_SETTINGS_ACTIVE: AtomicBool = AtomicBool::new(false);
static NEW_GUILD_KNOWN_IDS: LazyLock<Mutex<(bool, std::collections::BTreeSet<String>)>> =
    LazyLock::new(|| Mutex::new((false, std::collections::BTreeSet::new())));

/// Returns whether `NewGuildSettings` is currently active.
pub fn new_guild_settings_active() -> bool {
    NEW_GUILD_SETTINGS_ACTIVE.load(Ordering::Acquire)
}

pub(super) struct NewGuildSettingsPlugin;

fn extract_guild_id(v: &Value) -> Option<String> {
    let raw = v.get("id").and_then(|id| {
        id.as_str()
            .map(str::to_owned)
            .or_else(|| id.as_u64().map(|n| n.to_string()))
    })?;
    let trimmed = raw.trim();
    (!trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit())).then(|| trimmed.to_owned())
}

impl NativePlugin for NewGuildSettingsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NEW_GUILD_SETTINGS_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        NEW_GUILD_SETTINGS_ACTIVE.store(true, Ordering::Release);
    }

    fn on_gateway_event(&self, event: &str, data: &Value, ctx: &PluginContext<'_>) {
        if !NEW_GUILD_SETTINGS_ACTIVE.load(Ordering::Acquire) {
            return;
        }
        match event {
            "READY" => {
                let mut guard = NEW_GUILD_KNOWN_IDS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                guard.0 = true;
                guard.1.clear();
                // Record every guild READY lists — including `unavailable: true` guilds — so their
                // deferred `GUILD_CREATE` is never mistaken for a new server join.
                if let Some(guilds) = data.get("guilds").and_then(Value::as_array) {
                    for g in guilds {
                        if let Some(id) = extract_guild_id(g) {
                            guard.1.insert(id);
                        }
                    }
                }
            }
            "GUILD_CREATE" => {
                let Some(id) = extract_guild_id(data) else {
                    return;
                };
                let is_newly_joined = {
                    let mut guard = NEW_GUILD_KNOWN_IDS
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if !guard.0 {
                        guard.1.insert(id.clone());
                        false
                    } else {
                        guard.1.insert(id.clone())
                    }
                };
                if is_newly_joined {
                    let payload = build_new_guild_settings_payload(ctx);
                    let path = format!("/users/@me/guilds/{id}/settings");
                    let gid = id.clone();
                    log::info!("newGuildSettings: applying settings to newly joined guild {id}");
                    if !actions::rest(Method::Patch, &path, Some(payload), move |res| match res {
                        Ok(resp) => log::info!(
                            "newGuildSettings: PATCH guild {gid} settings -> HTTP {}",
                            resp.status
                        ),
                        Err(err) => {
                            log::warn!("newGuildSettings: PATCH guild {gid} settings failed: {err:?}")
                        }
                    }) {
                        log::warn!("newGuildSettings: could not queue PATCH for guild {id}");
                    }
                }
            }
            "GUILD_DELETE" => {
                // Temporary guild outages (`unavailable: true`) are NOT server leaves.
                if data.get("unavailable").and_then(Value::as_bool) == Some(true) {
                    return;
                }
                if let Some(id) = extract_guild_id(data) {
                    NEW_GUILD_KNOWN_IDS
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .1
                        .remove(&id);
                }
            }
            _ => {}
        }
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        NEW_GUILD_SETTINGS_ACTIVE.store(false, Ordering::Release);
        let mut guard = NEW_GUILD_KNOWN_IDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.0 = false;
        guard.1.clear();
    }
}

// ---------------------------------------------------------------------------
// 8. NoDevtoolsWarning
// ---------------------------------------------------------------------------

pub static NO_DEVTOOLS_WARNING_SPEC: PluginSpec = PluginSpec {
    id: "noDevtoolsWarning",
    name: "NoDevtoolsWarning",
    description: "Disables the 'HOLD UP' banner in the console. As a side effect, also prevents Discord from hiding your token, which prevents random logouts.",
    authors: &["GibsonHF"],
    tags: &["Developers", "Console"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

static NO_DEVTOOLS_WARNING_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Returns whether `NoDevtoolsWarning` is enabled and suppressing the DevTools warning/token-wipe.
pub fn no_devtools_warning_active() -> bool {
    NO_DEVTOOLS_WARNING_ACTIVE.load(Ordering::Acquire)
}

/// Returns `true` if a console message is Discord's "Hold Up!" self-XSS banner and should be dropped.
pub fn should_suppress_devtools_banner(message: &str) -> bool {
    if !NO_DEVTOOLS_WARNING_ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    let lower = message.to_ascii_lowercase();
    lower.contains("hold up!")
        || lower.contains("copy/paste something here")
        || lower.contains("self-xss")
        || lower.contains("setdevtoolscallbacks")
}

/// Returns `true` when Discord should keep the auth token intact instead of wiping localStorage
/// upon opening DevTools.
pub fn should_preserve_auth_token_on_devtools() -> bool {
    NO_DEVTOOLS_WARNING_ACTIVE.load(Ordering::Acquire)
}

pub(super) struct NoDevtoolsWarningPlugin;

impl NativePlugin for NoDevtoolsWarningPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NO_DEVTOOLS_WARNING_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        NO_DEVTOOLS_WARNING_ACTIVE.store(true, Ordering::Release);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        NO_DEVTOOLS_WARNING_ACTIVE.store(false, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// 10. NoSystemBadge (noSystemBadge.discordDesktop)
// ---------------------------------------------------------------------------

pub static NO_SYSTEM_BADGE_SPEC: PluginSpec = PluginSpec {
    id: "noSystemBadge.discordDesktop",
    name: "NoSystemBadge",
    description: "Disables the taskbar and system tray unread count badge.",
    authors: &["GibsonHF"],
    tags: &["Notifications", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::SYSTEM_BADGE,
    settings: &[],
};

static NO_SYSTEM_BADGE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Returns `true` when taskbar/tray unread badges should be suppressed.
#[allow(dead_code)]
pub fn should_suppress_system_badge() -> bool {
    NO_SYSTEM_BADGE_ACTIVE.load(Ordering::Acquire)
}

/// Computes the effective taskbar/system tray unread badge count.
pub fn effective_system_badge_count(raw_unread: u32) -> u32 {
    if should_suppress_system_badge() {
        0
    } else {
        raw_unread
    }
}

pub(super) struct NoSystemBadgePlugin;

impl NativePlugin for NoSystemBadgePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NO_SYSTEM_BADGE_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        NO_SYSTEM_BADGE_ACTIVE.store(true, Ordering::Release);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        NO_SYSTEM_BADGE_ACTIVE.store(false, Ordering::Release);
    }
}
