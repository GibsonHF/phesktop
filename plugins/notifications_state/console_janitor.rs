//! ConsoleJanitor plugin.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::Value;

use crate::plugins::api::{
    parse_id_list, HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

// ---------------------------------------------------------------------------
// 2. ConsoleJanitor
// ---------------------------------------------------------------------------

static CONSOLE_JANITOR_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "disableLoggers",
        label: "Disable Loggers",
        description: "Disables Discords loggers",
        kind: SettingKind::Bool { default: false },
        requires_restart: true,
    },
    SettingDef {
        key: "disableSpotifyLogger",
        label: "Disable Spotify Logger",
        description: "Disable the Spotify logger, which leaks account information and access token",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
    SettingDef {
        key: "whitelistedLoggers",
        label: "Whitelisted Loggers",
        description: "Semicolon (;) separated list of loggers to allow even if others are hidden",
        kind: SettingKind::String {
            default: "GatewaySocket; Routing/Utils",
            placeholder: "GatewaySocket; Routing/Utils",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "allowLevel",
        label: "Allow Level",
        description: "",
        kind: SettingKind::String {
            default: "error",
            placeholder: "error, warn, trace, log, info, debug",
        },
        requires_restart: false,
    },
];

pub static CONSOLE_JANITOR_SPEC: PluginSpec = PluginSpec {
    id: "consoleJanitor",
    name: "ConsoleJanitor",
    description: "Disables annoying console messages/errors",
    authors: &["GibsonHF"],
    tags: &["Developers", "Console", "Utility"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: CONSOLE_JANITOR_SETTINGS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConsoleLevel {
    Error,
    Warn,
    Trace,
    Log,
    Info,
    Debug,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleAllowedLevels {
    pub error: bool,
    pub warn: bool,
    pub trace: bool,
    pub log: bool,
    pub info: bool,
    pub debug: bool,
}

impl Default for ConsoleAllowedLevels {
    fn default() -> Self {
        Self {
            error: true,
            warn: false,
            trace: false,
            log: false,
            info: false,
            debug: false,
        }
    }
}

impl ConsoleAllowedLevels {
    pub fn allows(&self, level: ConsoleLevel) -> bool {
        match level {
            ConsoleLevel::Error => self.error,
            ConsoleLevel::Warn => self.warn,
            ConsoleLevel::Trace => self.trace,
            ConsoleLevel::Log => self.log,
            ConsoleLevel::Info => self.info,
            ConsoleLevel::Debug => self.debug,
        }
    }

    pub fn from_context(ctx: &PluginContext<'_>) -> Self {
        if let Some(raw) = ctx
            .config
            .plugin_settings
            .get(CONSOLE_JANITOR_SPEC.id)
            .and_then(|m| m.get("allowLevel"))
        {
            if let Some(obj) = raw.as_object() {
                let d = Self::default();
                return Self {
                    error: obj.get("error").and_then(Value::as_bool).unwrap_or(d.error),
                    warn: obj.get("warn").and_then(Value::as_bool).unwrap_or(d.warn),
                    trace: obj.get("trace").and_then(Value::as_bool).unwrap_or(d.trace),
                    log: obj.get("log").and_then(Value::as_bool).unwrap_or(d.log),
                    info: obj.get("info").and_then(Value::as_bool).unwrap_or(d.info),
                    debug: obj.get("debug").and_then(Value::as_bool).unwrap_or(d.debug),
                };
            }
            if let Some(s) = raw.as_str() {
                return Self::from_delimited_str(s);
            }
        }
        Self::from_delimited_str(ctx.str("allowLevel"))
    }

    fn from_delimited_str(raw: &str) -> Self {
        let mut levels = Self {
            error: false,
            warn: false,
            trace: false,
            log: false,
            info: false,
            debug: false,
        };
        for token in parse_id_list(raw) {
            match token.to_ascii_lowercase().as_str() {
                "error" => levels.error = true,
                "warn" | "warning" => levels.warn = true,
                "trace" => levels.trace = true,
                "log" => levels.log = true,
                "info" => levels.info = true,
                "debug" => levels.debug = true,
                _ => {}
            }
        }
        levels
    }
}

#[derive(Clone, Debug, Default)]
pub struct ConsoleJanitorPolicy {
    pub active: bool,
    pub disable_loggers: bool,
    pub disable_spotify_logger: bool,
    pub whitelisted_loggers: Vec<String>,
    pub allow_level: ConsoleAllowedLevels,
}

impl ConsoleJanitorPolicy {
    pub fn from_context(ctx: &PluginContext<'_>, active: bool) -> Self {
        let whitelisted_loggers = ctx
            .str("whitelistedLoggers")
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .collect();
        Self {
            active,
            disable_loggers: ctx.bool("disableLoggers"),
            disable_spotify_logger: ctx.bool("disableSpotifyLogger"),
            whitelisted_loggers,
            allow_level: ConsoleAllowedLevels::from_context(ctx),
        }
    }

    pub fn should_allow(&self, logger: &str, level: ConsoleLevel, message: &str) -> bool {
        if !self.active {
            return true;
        }
        let logger_lower = logger.trim().to_ascii_lowercase();
        let msg_lower = message.to_ascii_lowercase();

        if self.disable_spotify_logger
            && (logger_lower.contains("spotify")
                || (msg_lower.contains("spotify") && msg_lower.contains("access_token")))
        {
            return false;
        }

        const NOISY_PATTERNS: &[&str] = &[
            "could not find locale",
            "invalid locale",
            "finddomnode is deprecated",
            "componentwillmount has been renamed",
            "componentwillreceiveprops has been renamed",
            "spellchecker",
            "sentry: ",
            "defaultprops will be removed",
        ];
        if NOISY_PATTERNS.iter().any(|p| msg_lower.contains(p)) {
            return false;
        }

        if self.disable_loggers {
            if self
                .whitelisted_loggers
                .iter()
                .any(|allowed| allowed == &logger_lower)
            {
                return true;
            }
            return self.allow_level.allows(level);
        }

        true
    }
}

static CONSOLE_JANITOR_STATE: LazyLock<RwLock<ConsoleJanitorPolicy>> =
    LazyLock::new(|| RwLock::new(ConsoleJanitorPolicy::default()));
static CONSOLE_JANITOR_SUPPRESSED: AtomicU64 = AtomicU64::new(0);

/// Evaluates whether a console/logger entry should pass `ConsoleJanitor` using an explicit context.
pub fn console_janitor_should_allow(
    logger: &str,
    level: ConsoleLevel,
    message: &str,
    ctx: &PluginContext<'_>,
) -> bool {
    let policy = ConsoleJanitorPolicy::from_context(ctx, true);
    let allowed = policy.should_allow(logger, level, message);
    if !allowed {
        CONSOLE_JANITOR_SUPPRESSED.fetch_add(1, Ordering::Relaxed);
    }
    allowed
}

/// Evaluates whether a console/logger entry should pass the currently active `ConsoleJanitor` state.
pub fn should_allow_console_log(logger: &str, level: ConsoleLevel, message: &str) -> bool {
    let allowed = CONSOLE_JANITOR_STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .should_allow(logger, level, message);
    if !allowed {
        CONSOLE_JANITOR_SUPPRESSED.fetch_add(1, Ordering::Relaxed);
    }
    allowed
}

/// Total console entries filtered out by `ConsoleJanitor` in this process.
pub fn console_janitor_suppressed_count() -> u64 {
    CONSOLE_JANITOR_SUPPRESSED.load(Ordering::Relaxed)
}

pub(super) struct ConsoleJanitorPlugin;

impl NativePlugin for ConsoleJanitorPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &CONSOLE_JANITOR_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let policy = ConsoleJanitorPolicy::from_context(ctx, true);
        *CONSOLE_JANITOR_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner) = policy;
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let policy = ConsoleJanitorPolicy::from_context(ctx, true);
        *CONSOLE_JANITOR_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner) = policy;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        *CONSOLE_JANITOR_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner) = ConsoleJanitorPolicy::default();
        CONSOLE_JANITOR_SUPPRESSED.store(0, Ordering::Relaxed);
    }
}
