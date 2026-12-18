use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, RwLock};

use crate::plugins::api::actions;
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind, Ui, UiAction,
    UiNode, UiTarget,
};

use super::gif_and_media_helpers::current_unix_ms;

// ---------------------------------------------------------------------------
// 13. JumpToTop
// ---------------------------------------------------------------------------

pub const JUMP_TO_TOP_SPEC: PluginSpec = PluginSpec {
    id: "jumpToTop",
    name: "JumpToTop",
    description: "Adds a button to jump to the first message in a channel",
    authors: &["GibsonHF"],
    tags: &["Chat", "Utility"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::UI,
    settings: &[],
};

const TOOLBAR_ANCHOR: UiTarget = UiTarget::Id("tb-pins");
const TOOLBAR: UiTarget = UiTarget::ParentOf(&TOOLBAR_ANCHOR);
const JUMP_TARGETS: &[UiTarget] = &[TOOLBAR];
const JUMP_TO_TOP: u32 = 1;

/// Builds the Discord route path that jumps to the very first message in a channel.
#[allow(dead_code)]
pub fn first_message_jump_path(guild_id: Option<&str>, channel_id: &str) -> String {
    let guild = guild_id
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .unwrap_or("@me");
    format!("/channels/{guild}/{}/0", channel_id.trim())
}

pub struct JumpToTopPlugin;

impl NativePlugin for JumpToTopPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &JUMP_TO_TOP_SPEC
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        JUMP_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, _ctx: &PluginContext<'_>) {
        if node.target() != TOOLBAR {
            return;
        }
        node.insert(
            node.len().saturating_sub(1),
            &Ui::icon_button("ArrowLargeUp", "Jump To Top", UiAction::new(JUMP_TO_TOP, 0)),
        );
    }

    fn on_ui_action(&self, action: UiAction, _ctx: &PluginContext<'_>) {
        if action.key != JUMP_TO_TOP {
            return;
        }
        actions::visible_channel(|channel| {
            if let Some(channel) = channel {
                actions::jump_to_message(channel, channel);
            }
        });
    }
}

// ---------------------------------------------------------------------------
// 14. LoadingQuotes
// ---------------------------------------------------------------------------

const LOADING_QUOTES_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "enablePluginPresetQuotes",
        label: "Enable Plugin Preset Quotes",
        description: "Enable the quotes preset by this plugin",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "enableDiscordPresetQuotes",
        label: "Enable Discord Tips",
        description: "Adds four Discord usage tips (in English) to the quotes",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "additionalQuotes",
        label: "Additional Quotes",
        description: "Additional custom quotes to possibly appear, separated by the below delimiter",
        kind: SettingKind::String {
            default: "",
            placeholder: "Quote 1|Quote 2|Quote 3",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "additionalQuotesDelimiter",
        label: "Additional Quotes Delimiter",
        description: "Delimiter for additional quotes",
        kind: SettingKind::String {
            default: "|",
            placeholder: "|",
        },
        requires_restart: false,
    },
];

pub const LOADING_QUOTES_SPEC: PluginSpec = PluginSpec {
    id: "loadingQuotes",
    name: "LoadingQuotes",
    description: "Replace Discords loading quotes",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Fun", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::DYNAMIC_THEME.0 | HookCaps::LOADING_QUOTES.0),
    settings: LOADING_QUOTES_SETTINGS,
};

/// Curated plugin preset loading quotes.
pub const PLUGIN_PRESET_QUOTES: &[&str] = &[
    "Reticulating splines at native Rust speed...",
    "Did you know? Phencord loads disabled plugins with zero hooks.",
    "Hold tight, polishing the ManaTheme tokens.",
    "Warming up the Wumpus engine...",
    "Pro tip: Hydration improves reaction times in chat.",
    "Calibrating emoji bypass flux capacitors...",
    "Untangling gateway heartbeats...",
    "Loading memes faster than a Discord update.",
];

/// Four Discord usage tips (enabled when `enableDiscordPresetQuotes` is true).
pub const DISCORD_PRESET_QUOTES: &[&str] = &[
    "Hold Shift while clicking an emoji to send multiple at once.",
    "Press Ctrl+K (or Cmd+K) to jump to any server, channel, or DM.",
    "Click the server name at the top left to configure notification overrides.",
    "You can mark a channel as read by pressing Escape.",
];

const EMPTY_QUOTES_FALLBACK: &str =
    "Did you really disable all loading quotes? What a buffoon you are...";

struct ActiveLoadingQuote {
    pool: Vec<String>,
    interned: Option<&'static str>,
}

/// A read after this long without one means the connecting screen is shown again.
const NEW_SCREEN_GAP_MS: u64 = 3_000;

static QUOTE_ROTATION_COUNTER: AtomicU64 = AtomicU64::new(0);
static LAST_QUOTE_READ_MS: AtomicU64 = AtomicU64::new(0);
static ACTIVE_LOADING_QUOTE: LazyLock<RwLock<ActiveLoadingQuote>> = LazyLock::new(|| {
    RwLock::new(ActiveLoadingQuote {
        pool: Vec::new(),
        interned: None,
    })
});
static INTERNED_LOADING_QUOTES: LazyLock<RwLock<Vec<&'static str>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

/// Returns `true` when `key` is one of Discord Phoenix's built-in loading screen quote i18n keys
/// (intentionally excluding `"LOADING_DID_YOU_KNOW"`, which is the section heading). The
/// connecting screen asks for `POLLS_MARKETING_EASTER_EGG_LOADING_LINE` on every start.
pub fn is_loading_quote_i18n_key(key: &str) -> bool {
    key == "POLLS_MARKETING_EASTER_EGG_LOADING_LINE"
        || key.starts_with("LOADING_TIP_")
        || key.starts_with("LOADING_LINE_")
        || key.starts_with("ACCESSIBILITY_LOADING_TIP_")
        || key.starts_with("LOADING_KEYBIND_TIP_")
}

/// Returns the `'static` loading quote to show when `LoadingQuotes` is enabled.
///
/// The connecting screen reads it on every frame, so the quote stays until the screen has not
/// asked for [`NEW_SCREEN_GAP_MS`], then the next show gets a new one. Quotes are interned on
/// display only, so typing in Settings never leaks interned strings.
pub fn active_loading_quote() -> Option<&'static str> {
    active_loading_quote_at(current_unix_ms())
}

/// [`active_loading_quote`] for a read at `now` (Unix milliseconds).
pub(super) fn active_loading_quote_at(now: u64) -> Option<&'static str> {
    let last = LAST_QUOTE_READ_MS.swap(now, Ordering::Relaxed);
    let new_screen = now.saturating_sub(last) >= NEW_SCREEN_GAP_MS;
    if !new_screen {
        if let Ok(guard) = ACTIVE_LOADING_QUOTE.read() {
            if let Some(s) = guard.interned {
                return Some(s);
            }
            if guard.pool.is_empty() {
                return None;
            }
        }
    }
    let mut guard = ACTIVE_LOADING_QUOTE.write().ok()?;
    if guard.pool.is_empty() {
        return None;
    }
    if new_screen || guard.interned.is_none() {
        let seed = QUOTE_ROTATION_COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(now);
        let len = guard.pool.len();
        let idx = (seed as usize) % len;
        let mut s = intern_loading_quote(&guard.pool[idx]);
        // The quote just shown is interned already, so this check leaks nothing.
        if len > 1 && guard.interned == Some(s) {
            s = intern_loading_quote(&guard.pool[(idx + 1) % len]);
        }
        guard.interned = Some(s);
    }
    guard.interned
}

#[cfg(test)]
pub(super) fn interned_loading_quote_count_for_test() -> usize {
    INTERNED_LOADING_QUOTES
        .read()
        .map_or(0, |pool| pool.len())
}

fn intern_loading_quote(text: &str) -> &'static str {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return EMPTY_QUOTES_FALLBACK;
    }
    if trimmed == EMPTY_QUOTES_FALLBACK {
        return EMPTY_QUOTES_FALLBACK;
    }
    if let Some(&s) = PLUGIN_PRESET_QUOTES
        .iter()
        .chain(DISCORD_PRESET_QUOTES.iter())
        .find(|&&q| q == trimmed)
    {
        return s;
    }
    let mut end = trimmed.len().min(512);
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let bounded = &trimmed[..end];
    if let Ok(pool) = INTERNED_LOADING_QUOTES.read() {
        if let Some(&existing) = pool.iter().find(|&&s| s == bounded) {
            return existing;
        }
    }
    if let Ok(mut pool) = INTERNED_LOADING_QUOTES.write() {
        if let Some(&existing) = pool.iter().find(|&&s| s == bounded) {
            return existing;
        }
        if pool.len() < 64 {
            let leaked: &'static str = Box::leak(bounded.to_owned().into_boxed_str());
            pool.push(leaked);
            return leaked;
        }
    }
    PLUGIN_PRESET_QUOTES[0]
}

fn sync_active_loading_quote(ctx: &PluginContext<'_>) {
    let pool = collect_loading_quotes(ctx);
    if let Ok(mut guard) = ACTIVE_LOADING_QUOTE.write() {
        guard.pool = pool;
        guard.interned = None;
    }
}

/// Builds the active pool of loading quotes honoring all 4 `LoadingQuotes` settings.
pub fn collect_loading_quotes(ctx: &PluginContext<'_>) -> Vec<String> {
    let mut quotes = Vec::new();

    if ctx.bool("enablePluginPresetQuotes") {
        quotes.extend(PLUGIN_PRESET_QUOTES.iter().map(|s| (*s).to_owned()));
    }
    if ctx.bool("enableDiscordPresetQuotes") {
        quotes.extend(DISCORD_PRESET_QUOTES.iter().map(|s| (*s).to_owned()));
    }

    let raw_additional = ctx.str("additionalQuotes");
    if !raw_additional.trim().is_empty() {
        let delimiter = ctx.str("additionalQuotesDelimiter");
        if delimiter.is_empty() {
            quotes.push(raw_additional.trim().to_owned());
        } else {
            for part in raw_additional.split(delimiter) {
                let trimmed = part.trim();
                if !trimmed.is_empty() {
                    quotes.push(trimmed.to_owned());
                }
            }
        }
    }

    if quotes.is_empty() {
        quotes.push(EMPTY_QUOTES_FALLBACK.to_owned());
    }

    quotes
}

/// Deterministically selects a loading quote for `seed`.
pub fn select_loading_quote(ctx: &PluginContext<'_>, seed: u64) -> Option<String> {
    let pool = collect_loading_quotes(ctx);
    if pool.is_empty() {
        return None;
    }
    let idx = (seed as usize) % pool.len();
    pool.into_iter().nth(idx)
}

fn escape_css_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(256));
    for ch in raw.chars().take(256) {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\'' => out.push_str("\\'"),
            ';' => out.push_str("\\3b "),
            '{' => out.push_str("\\7b "),
            '}' => out.push_str("\\7d "),
            '/' => out.push_str("\\2f "),
            '*' => out.push_str("\\2a "),
            c if c.is_control() => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

pub struct LoadingQuotesPlugin;

impl NativePlugin for LoadingQuotesPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &LOADING_QUOTES_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        sync_active_loading_quote(ctx);
        self.sync_theme(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        sync_active_loading_quote(ctx);
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        if let Ok(mut guard) = ACTIVE_LOADING_QUOTE.write() {
            guard.pool = Vec::new();
            guard.interned = None;
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let seed = QUOTE_ROTATION_COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(current_unix_ms());
        let pool = collect_loading_quotes(ctx);
        let chosen = select_loading_quote(ctx, seed).unwrap_or_default();
        let escaped = escape_css_string(&chosen);

        Some(format!(
            "/* Phencord: LoadingQuotes */\n\
             :root {{\n\
               --phencord-loading-quotes-count: {};\n\
               --phencord-loading-quote: \"{escaped}\";\n\
             }}\n\
             [class*=\"ready_\"] [class*=\"quote_\"]::after {{\n\
               content: var(--phencord-loading-quote);\n\
             }}\n",
            pool.len(),
        ))
    }
}
