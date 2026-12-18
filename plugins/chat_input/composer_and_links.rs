use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use crate::plugins::api::actions;
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind, Ui, UiColor,
    UiNode, UiTarget,
};

static LAST_CHAR_COUNT: AtomicUsize = AtomicUsize::new(0);
static COMPOSER_POLL_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static LAST_POLL_MS: AtomicU64 = AtomicU64::new(0);
static LAST_PANE_HASH: AtomicU64 = AtomicU64::new(0);
static POLL_EPOCH: OnceLock<Instant> = OnceLock::new();
static GIF_PASTE_ACTIVE: AtomicBool = AtomicBool::new(false);
static NO_MASKED_URL_PASTE_ACTIVE: AtomicBool = AtomicBool::new(false);
const DISCORD_CHAR_LIMIT: usize = 2000;
const COMPOSER_POLL_MIN_INTERVAL_MS: u64 = 50;
const MAX_GIF_URL_BYTES: usize = 4096;

const COMPOSER_AREA: UiTarget = UiTarget::Id("composer-area");
const CHAR_COUNTER_TARGETS: &[UiTarget] = &[COMPOSER_AREA];

/// Character counter diagnostic summary for a composer or message string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CharCountDiag {
    pub count: usize,
    pub limit: usize,
    pub remaining: isize,
    pub tier: &'static str,
    pub color_hex: &'static str,
}

/// Evaluates Discord character limit diagnostics from a character count, honoring `colorEffects`.
pub fn evaluate_char_count_len(count: usize, color_effects: bool) -> CharCountDiag {
    let remaining = DISCORD_CHAR_LIMIT as isize - count as isize;
    let tier = if count > DISCORD_CHAR_LIMIT {
        "over_limit"
    } else if count >= 1800 {
        "danger"
    } else if count >= 1500 {
        "warning"
    } else {
        "normal"
    };
    let color_hex = if !color_effects {
        "#949ba4"
    } else {
        match tier {
            "over_limit" | "danger" => "#f04747",
            "warning" => "#faa61a",
            _ => "#949ba4",
        }
    };
    CharCountDiag {
        count,
        limit: DISCORD_CHAR_LIMIT,
        remaining,
        tier,
        color_hex,
    }
}

/// Evaluates Discord character limit diagnostics honoring `colorEffects`.
#[cfg(test)]
pub fn evaluate_char_count(content: &str, color_effects: bool) -> CharCountDiag {
    evaluate_char_count_len(content.chars().count(), color_effects)
}

/// Builds the native GPUI character-counter badge for `composer-area`, or `None` when empty.
pub(crate) fn character_counter_badge(count: usize, color_effects: bool) -> Option<Ui> {
    if count == 0 {
        return None;
    }
    let diag = evaluate_char_count_len(count, color_effects);
    let color = if !color_effects {
        UiColor::Muted
    } else {
        match diag.tier {
            "over_limit" | "danger" => UiColor::Rgb(0xf04747),
            "warning" => UiColor::Rgb(0xfaa61a),
            _ => UiColor::Muted,
        }
    };
    let weight = if matches!(diag.tier, "over_limit" | "danger") {
        600.0
    } else {
        500.0
    };
    Some(Ui::Text {
        text: format!("{count} / {DISCORD_CHAR_LIMIT}"),
        color: Some(color),
        size: Some(11.0),
        weight: Some(weight),
    })
}

fn monotonic_poll_ms() -> u64 {
    let start = POLL_EPOCH.get_or_init(Instant::now);
    // Offset by 1 so `0` unambiguously means "no poll recorded yet".
    start.elapsed().as_millis().min(u64::MAX as u128 - 1) as u64 + 1
}

fn update_live_char_count(count: usize) {
    if LAST_CHAR_COUNT.swap(count, Ordering::AcqRel) != count {
        crate::ui_tap::request_refresh();
    }
}

fn hash_pane_label(label: Option<&str>) -> u64 {
    let Some(s) = label else {
        return 0;
    };
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h.max(1)
}

/// Schedules an async `actions::composer_text` poll gated by an in-flight flag and 50 ms throttle.
/// Passing `force = true` (used on channel switches) bypasses the 50 ms throttle immediately.
pub(crate) fn poll_live_composer_count_at(now_ms: u64, force: bool) -> bool {
    let prev_ms = LAST_POLL_MS.load(Ordering::Acquire);
    if !force && prev_ms != 0 && now_ms.saturating_sub(prev_ms) < COMPOSER_POLL_MIN_INTERVAL_MS {
        return false;
    }
    if COMPOSER_POLL_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }

    struct PollInFlightGuard;
    impl Drop for PollInFlightGuard {
        fn drop(&mut self) {
            COMPOSER_POLL_IN_FLIGHT.store(false, Ordering::Release);
        }
    }

    let guard = PollInFlightGuard;
    let queued = actions::composer_text(move |live| {
        let _guard = guard;
        update_live_char_count(live.map_or(0, |s| s.chars().count()));
    });
    if queued {
        LAST_POLL_MS.store(now_ms, Ordering::Release);
    }
    queued
}

/// Returns the character count observed on the most recent composer update.
#[cfg(test)]
pub fn last_observed_char_count() -> usize {
    LAST_CHAR_COUNT.load(Ordering::Relaxed)
}

#[cfg(test)]
pub(crate) fn reset_char_counter_for_tests(count: usize) {
    LAST_CHAR_COUNT.store(count, Ordering::Release);
    COMPOSER_POLL_IN_FLIGHT.store(false, Ordering::Release);
    LAST_POLL_MS.store(0, Ordering::Release);
    LAST_PANE_HASH.store(0, Ordering::Release);
}

/// Returns whether `GifPaste` is currently active and intercepting GIF picker sends.
pub fn is_gif_paste_active() -> bool {
    GIF_PASTE_ACTIVE.load(Ordering::Acquire)
}

/// Validates a GIF URL captured from the picker send future and inserts it into the composer.
/// Returns `true` iff the URL was valid and queued for insertion.
pub fn handle_gif_picker_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_GIF_URL_BYTES
        || trimmed.chars().any(char::is_control)
        || !(trimmed.starts_with("http://") || trimmed.starts_with("https://"))
    {
        return false;
    }
    actions::composer_insert(&format!("{trimmed} "), true)
}

/// Returns whether `NoMaskedUrlPaste` is currently active and bypassing paste auto-masking.
pub fn is_no_masked_url_paste_active() -> bool {
    NO_MASKED_URL_PASTE_ACTIVE.load(Ordering::Acquire)
}

// ---------------------------------------------------------------------------
// 4. CharacterCounter
// ---------------------------------------------------------------------------

pub(super) struct CharacterCounter;

static CHARACTER_COUNTER_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "colorEffects",
    label: "Color Effects",
    description: "Enable yellow/red colouring as you get closer to the character limit",
    kind: SettingKind::Bool { default: true },
    requires_restart: false,
}];

static CHARACTER_COUNTER_SPEC: PluginSpec = PluginSpec {
    id: "characterCounter",
    name: "CharacterCounter",
    description: "Adds a character counter to the chat input",
    authors: &["GibsonHF"],
    tags: &["Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::UI,
    settings: CHARACTER_COUNTER_SETTINGS,
};

impl NativePlugin for CharacterCounter {
    fn spec(&self) -> &'static PluginSpec {
        &CHARACTER_COUNTER_SPEC
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        CHAR_COUNTER_TARGETS
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        LAST_POLL_MS.store(0, Ordering::Release);
        LAST_PANE_HASH.store(0, Ordering::Release);
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        if node.target() != COMPOSER_AREA {
            return;
        }
        let pane_hash = hash_pane_label(node.ancestor_label("chat-pane"));
        let pane_changed =
            pane_hash != 0 && LAST_PANE_HASH.swap(pane_hash, Ordering::AcqRel) != pane_hash;
        let _ = poll_live_composer_count_at(monotonic_poll_ms(), pane_changed);
        let count = LAST_CHAR_COUNT.load(Ordering::Acquire);
        if let Some(badge) = character_counter_badge(count, ctx.bool("colorEffects")) {
            let _ = node.push(&badge);
        }
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        LAST_CHAR_COUNT.store(0, Ordering::Release);
        COMPOSER_POLL_IN_FLIGHT.store(false, Ordering::Release);
        LAST_POLL_MS.store(0, Ordering::Release);
        LAST_PANE_HASH.store(0, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// 11. GifPaste
// ---------------------------------------------------------------------------

pub(super) struct GifPaste;

static GIF_PASTE_SPEC: PluginSpec = PluginSpec {
    id: "gifPaste",
    name: "GifPaste",
    description: "Makes picking a gif in the gif picker insert a link into the chatbox instead of instantly sending it",
    authors: &["GibsonHF"],
    tags: &["Media", "Chat"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::PICKER_SEND,
    settings: &[],
};

impl NativePlugin for GifPaste {
    fn spec(&self) -> &'static PluginSpec {
        &GIF_PASTE_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        GIF_PASTE_ACTIVE.store(true, Ordering::Release);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        GIF_PASTE_ACTIVE.store(false, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// 15. NoMaskedUrlPaste
// ---------------------------------------------------------------------------

pub(super) struct NoMaskedUrlPaste;

static NO_MASKED_URL_PASTE_SPEC: PluginSpec = PluginSpec {
    id: "noMaskedUrlPaste",
    name: "NoMaskedUrlPaste",
    description: "Pasting a link while having text selected will not paste as masked URL",
    authors: &["GibsonHF"],
    tags: &["Chat", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::CLIENT_GATES,
    settings: &[],
};

impl NativePlugin for NoMaskedUrlPaste {
    fn spec(&self) -> &'static PluginSpec {
        &NO_MASKED_URL_PASTE_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        NO_MASKED_URL_PASTE_ACTIVE.store(true, Ordering::Release);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        NO_MASKED_URL_PASTE_ACTIVE.store(false, Ordering::Release);
    }
}
