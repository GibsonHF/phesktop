//! ConsoleShortcuts, CopyUserURLs, Experiments, and F8Break plugins.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::{json, Value};

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec};

use super::helpers::validate_snowflake;

// ============================================================================
// 5. ConsoleShortcuts
// ============================================================================

const CONSOLE_SHORTCUTS_SPEC: PluginSpec = PluginSpec {
    id: "consoleShortcuts",
    name: "ConsoleShortcuts",
    description: "Adds shorter Aliases for many things on the window. Run `shortcutList` for a list.",
    authors: &["GibsonHF"],
    tags: &["Developers", "Console", "Shortcuts", "Utility"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::LOCAL_STORE,
    settings: &[],
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleShortcut {
    pub alias: &'static str,
    pub target: &'static str,
    pub summary: &'static str,
}

pub const CONSOLE_SHORTCUT_CATALOG: &[ConsoleShortcut] = &[
    ConsoleShortcut {
        alias: "shortcutList",
        target: "Phencord.ConsoleShortcuts.list()",
        summary: "Lists all registered console shortcut aliases",
    },
    ConsoleShortcut {
        alias: "find",
        target: "Phencord.Runtime.findModule",
        summary: "Finds a module matching a predicate",
    },
    ConsoleShortcut {
        alias: "findByProps",
        target: "Phencord.Runtime.findByProps",
        summary: "Finds a module exporting the given properties",
    },
    ConsoleShortcut {
        alias: "findStore",
        target: "Phencord.Runtime.findStore",
        summary: "Looks up a Flux store by display name",
    },
    ConsoleShortcut {
        alias: "FluxDispatcher",
        target: "Phencord.Flux.Dispatcher",
        summary: "Client Flux event dispatcher",
    },
    ConsoleShortcut {
        alias: "UserStore",
        target: "Phencord.Stores.UserStore",
        summary: "Cached Discord user store",
    },
    ConsoleShortcut {
        alias: "GuildStore",
        target: "Phencord.Stores.GuildStore",
        summary: "Cached Discord guild store",
    },
    ConsoleShortcut {
        alias: "ChannelStore",
        target: "Phencord.Stores.ChannelStore",
        summary: "Cached Discord channel store",
    },
    ConsoleShortcut {
        alias: "MessageStore",
        target: "Phencord.Stores.MessageStore",
        summary: "Cached Discord message store",
    },
    ConsoleShortcut {
        alias: "ThemeEngine",
        target: "Phencord.Themes.Engine",
        summary: "Native Phencord CSS and ManaTheme token engine",
    },
    ConsoleShortcut {
        alias: "Plugins",
        target: "Phencord.Plugins.Registry",
        summary: "Native Phencord plugin registry and active state",
    },
];

/// Resolves a developer console shortcut alias to its target descriptor.
pub fn resolve_console_shortcut(alias: &str) -> Option<&'static ConsoleShortcut> {
    let needle = alias.trim();
    CONSOLE_SHORTCUT_CATALOG
        .iter()
        .find(|entry| entry.alias == needle)
}

/// Formats the `shortcutList` developer reference table.
pub fn format_console_shortcut_list() -> String {
    let mut out = String::from("Phencord Console Shortcuts:\n");
    for s in CONSOLE_SHORTCUT_CATALOG {
        out.push_str(&format!("  {} -> {} ({})\n", s.alias, s.target, s.summary));
    }
    out
}

static CONSOLE_SHORTCUTS_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(super) struct ConsoleShortcutsPlugin;

impl NativePlugin for ConsoleShortcutsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &CONSOLE_SHORTCUTS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        CONSOLE_SHORTCUTS_ACTIVE.store(true, Ordering::Release);
        let names: Vec<&str> = CONSOLE_SHORTCUT_CATALOG.iter().map(|s| s.alias).collect();
        ctx.save_store(&json!({ "enabled": true, "shortcuts": names }));
        log::debug!("consoleShortcuts: registered {} aliases", names.len());
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        CONSOLE_SHORTCUTS_ACTIVE.store(false, Ordering::Release);
        ctx.save_store(&json!({ "enabled": false }));
    }
}

// ============================================================================
// 6. CopyUserURLs
// ============================================================================

const COPY_USER_URLS_SPEC: PluginSpec = PluginSpec {
    id: "copyUserURLs",
    name: "CopyUserURLs",
    description: "Discord already has this: with Developer Mode on, open a profile menu, Copy User Info > Copy Profile Link.",
    authors: &["GibsonHF"],
    tags: &["Utility", "Friends"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

/// Generates the canonical `<https://discord.com/users/{id}>` link for a validated user snowflake.
pub fn format_user_url(user_id: &str) -> Option<String> {
    let id = validate_snowflake(user_id)?;
    Some(format!("<https://discord.com/users/{id}>"))
}

/// Extracts `author.id` (or `id`) from a Discord JSON object and builds its canonical user URL.
pub fn format_user_url_from_json(obj: &Value) -> Option<String> {
    let id = obj
        .get("author")
        .and_then(|a| a.get("id"))
        .and_then(Value::as_str)
        .or_else(|| obj.get("id").and_then(Value::as_str))?;
    format_user_url(id)
}

pub(super) struct CopyUserUrlsPlugin;

impl NativePlugin for CopyUserUrlsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &COPY_USER_URLS_SPEC
    }
}

// ============================================================================
// 9. Experiments
// ============================================================================

const EXPERIMENTS_SPEC: PluginSpec = PluginSpec {
    id: "experiments",
    name: "Experiments",
    description: "Enable Access to Experiments & other dev-only features in Discord!",
    authors: &["GibsonHF"],
    tags: &["Developers", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::EXPERIMENTS
        .union(HookCaps::DYNAMIC_THEME)
        .union(HookCaps::LOCAL_STORE),
    settings: &[],
};

const MAX_EXPERIMENT_OVERRIDES: usize = 256;

static LOCAL_EXPERIMENT_OVERRIDES: LazyLock<RwLock<BTreeMap<String, i32>>> =
    LazyLock::new(|| RwLock::new(BTreeMap::new()));

/// Records a local client-side developer experiment bucket override (capped at 256 entries).
pub fn set_local_experiment_bucket(experiment_id: &str, bucket: i32) {
    let key = experiment_id.trim();
    if key.is_empty() || key.len() > 128 {
        return;
    }
    let mut map = LOCAL_EXPERIMENT_OVERRIDES
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    if !map.contains_key(key) && map.len() >= MAX_EXPERIMENT_OVERRIDES {
        let _ = map.pop_first();
    }
    map.insert(key.to_owned(), bucket);
}

/// Reads a local client-side developer experiment bucket override if set.
pub fn get_local_experiment_bucket(experiment_id: &str) -> Option<i32> {
    LOCAL_EXPERIMENT_OVERRIDES
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(experiment_id.trim())
        .copied()
}

/// Clears all local client-side developer experiment overrides.
pub fn clear_local_experiment_buckets() {
    LOCAL_EXPERIMENT_OVERRIDES
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

pub(super) struct ExperimentsPlugin;

impl NativePlugin for ExperimentsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &EXPERIMENTS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        self.sync_theme(ctx);
        let overrides = LOCAL_EXPERIMENT_OVERRIDES
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        ctx.save_store(&json!({ "developerUiVisible": true, "overrides": overrides }));
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        clear_local_experiment_buckets();
        ctx.clear_css();
        ctx.save_store(&json!({ "developerUiVisible": false }));
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "/* Phencord: Experiments developer diagnostics indicator */\n\
             :root { --phencord-experiments-panel: 1; }\n"
                .to_owned(),
        )
    }
}

// ============================================================================
// 10. F8Break
// ============================================================================

const F8_BREAK_SPEC: PluginSpec = PluginSpec {
    id: "f8break",
    name: "F8Break",
    description: "Pause the client when you press F8 with DevTools (+ breakpoints) open.",
    authors: &["GibsonHF"],
    tags: &["Developers", "Shortcuts"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

static F8_BREAK_ENABLED: AtomicBool = AtomicBool::new(false);
static F8_BREAK_TRIGGER_COUNT: AtomicU64 = AtomicU64::new(0);

/// Evaluates whether a key event should trigger the F8 DevTools breakpoint helper.
pub fn should_trigger_f8_break(key: &str, devtools_open: bool) -> bool {
    if !F8_BREAK_ENABLED.load(Ordering::Acquire) || !devtools_open {
        return false;
    }
    if key.eq_ignore_ascii_case("F8") {
        F8_BREAK_TRIGGER_COUNT.fetch_add(1, Ordering::Relaxed);
        true
    } else {
        false
    }
}

/// Returns how many times the F8 diagnostic break helper fired in this session.
pub fn f8_break_trigger_count() -> u64 {
    F8_BREAK_TRIGGER_COUNT.load(Ordering::Relaxed)
}

pub(super) struct F8BreakPlugin;

impl NativePlugin for F8BreakPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &F8_BREAK_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        F8_BREAK_ENABLED.store(true, Ordering::Release);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        F8_BREAK_ENABLED.store(false, Ordering::Release);
    }
}
