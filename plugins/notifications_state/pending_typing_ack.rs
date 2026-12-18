//! NoPendingCount, NoTypingAnimation, ReadAllNotificationsButton, and SortFriendRequests plugins.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use serde_json::{json, Value};

use super::read_all_state::{ack_bulk_body, ReadAllState, ACK_BULK_CHUNK};
use crate::plugin_bus::friend_rows;
use crate::plugins::api::actions::{self, Method, RestError, RestResponse, ToastKind};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind, Ui, UiAction,
    UiNode, UiTarget, UiText,
};

// ---------------------------------------------------------------------------
// 9. NoPendingCount
// ---------------------------------------------------------------------------

static NO_PENDING_COUNT_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "hideFriendRequestsCount",
        label: "Hide Friend Requests Count",
        description: "Hide incoming friend requests count",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
    SettingDef {
        key: "hideMessageRequestsCount",
        label: "Hide Message Requests Count",
        description: "Hide message requests count",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
    SettingDef {
        key: "hidePremiumOffersCount",
        label: "Hide Premium Offers Count",
        description: "Hide nitro offers count",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
];

pub static NO_PENDING_COUNT_SPEC: PluginSpec = PluginSpec {
    id: "noPendingCount",
    name: "NoPendingCount",
    description: "Removes the ping count of incoming friend requests, message requests, and nitro offers.",
    authors: &["GibsonHF"],
    tags: &["Notifications", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::UI,
    settings: NO_PENDING_COUNT_SETTINGS,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingCounts {
    pub friend_requests: u32,
    pub message_requests: u32,
    pub premium_offers: u32,
}

impl PendingCounts {
    pub fn total(&self) -> u32 {
        self.friend_requests
            .saturating_add(self.message_requests)
            .saturating_add(self.premium_offers)
    }
}

/// Applies `NoPendingCount` settings to raw pending badge counters.
pub fn no_pending_count_filter(counts: PendingCounts, ctx: &PluginContext<'_>) -> PendingCounts {
    PendingCounts {
        friend_requests: if ctx.bool("hideFriendRequestsCount") {
            0
        } else {
            counts.friend_requests
        },
        message_requests: if ctx.bool("hideMessageRequestsCount") {
            0
        } else {
            counts.message_requests
        },
        premium_offers: if ctx.bool("hidePremiumOffersCount") {
            0
        } else {
            counts.premium_offers
        },
    }
}

const FRIEND_ROWS: &[UiTarget] = &[UiTarget::Id("dm-friends-row"), UiTarget::Id("dm-friends-link")];
const MESSAGE_REQUEST_ROWS: &[UiTarget] = &[
    UiTarget::Id("dm-message-requests-link"),
    UiTarget::Id("message-requests"),
];
const PREMIUM_ROWS: &[UiTarget] = &[UiTarget::Id("dm-nitro-row"), UiTarget::Id("dm-nitro-tab-badge-now")];
const PENDING_COUNT_SCOPES: &[UiTarget] = &[
    UiTarget::Id("dm-friends-row"),
    UiTarget::Id("dm-friends-link"),
    UiTarget::Id("dm-message-requests-link"),
    UiTarget::Id("message-requests"),
    UiTarget::Id("dm-nitro-row"),
    UiTarget::Id("dm-nitro-tab-badge-now"),
];

pub(super) fn is_count(text: &str) -> bool {
    let text = text.trim().trim_end_matches('+');
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

pub(super) struct NoPendingCountPlugin;

impl NativePlugin for NoPendingCountPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NO_PENDING_COUNT_SPEC
    }

    fn ui_text_scopes(&self) -> &'static [UiTarget] {
        PENDING_COUNT_SCOPES
    }

    fn on_ui_text(&self, text: &mut UiText<'_>, ctx: &PluginContext<'_>) {
        if !is_count(text.text()) {
            return;
        }
        let hidden = [
            ("hideFriendRequestsCount", FRIEND_ROWS),
            ("hideMessageRequestsCount", MESSAGE_REQUEST_ROWS),
            ("hidePremiumOffersCount", PREMIUM_ROWS),
        ]
        .iter()
        .any(|(key, rows)| ctx.bool(key) && rows.iter().any(|row| text.has_ancestor(*row)));
        if hidden {
            text.set_text("");
        }
    }
}

// ---------------------------------------------------------------------------
// 11. NoTypingAnimation
// ---------------------------------------------------------------------------

pub static NO_TYPING_ANIMATION_SPEC: PluginSpec = PluginSpec {
    id: "noTypingAnimation",
    name: "NoTypingAnimation",
    description: "Disables the CPU-intensive typing dots animation",
    authors: &["GibsonHF"],
    tags: &["Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::DYNAMIC_THEME.0 | HookCaps::TYPING_ANIMATION.0),
    settings: &[],
};

static NO_TYPING_ANIMATION_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Returns whether typing dots bounce animations are currently disabled.
pub fn is_typing_animation_disabled() -> bool {
    NO_TYPING_ANIMATION_ACTIVE.load(Ordering::Acquire)
}

pub(super) struct NoTypingAnimationPlugin;

impl NativePlugin for NoTypingAnimationPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NO_TYPING_ANIMATION_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        NO_TYPING_ANIMATION_ACTIVE.store(true, Ordering::Release);
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        NO_TYPING_ANIMATION_ACTIVE.store(false, Ordering::Release);
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "/* Phencord: NoTypingAnimation */\n\
             [class*=\"typingDots\"] *,\n\
             [class*=\"pulsingEllipsis\"] *,\n\
             [class*=\"ellipsis_\"] *,\n\
             [class*=\"dots_\"] circle,\n\
             [class*=\"spinnerItem\"] {\n\
               animation: none !important;\n\
               transition: none !important;\n\
               transform: none !important;\n\
             }\n"
            .to_owned(),
        )
    }
}

// ---------------------------------------------------------------------------
// 13. ReadAllNotificationsButton
// ---------------------------------------------------------------------------

pub static READ_ALL_NOTIFICATIONS_BUTTON_SPEC: PluginSpec = PluginSpec {
    id: "readAllNotificationsButton",
    name: "ReadAllNotificationsButton",
    description: "Read all server notifications with a single button click!",
    authors: &["GibsonHF"],
    tags: &["Notifications", "Shortcuts"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &["_api/serverList"],
    capabilities: HookCaps::GATEWAY.union(HookCaps::UI),
    settings: &[],
};

const RAIL: UiTarget = UiTarget::Id("rail");
const READ_ALL_TARGETS: &[UiTarget] = &[RAIL];
const READ_ALL: u32 = 1;

/// Builds a deduplicated Discord `BULK_ACK` payload for marking all unread channels as read.
pub fn build_bulk_ack_payload(unread_channels: &[(String, String)]) -> Value {
    let mut dedup: BTreeMap<&str, &str> = BTreeMap::new();
    for (channel_id, message_id) in unread_channels {
        let cid = channel_id.trim();
        let mid = message_id.trim();
        if !cid.is_empty() && !mid.is_empty() {
            dedup.insert(cid, mid);
        }
    }
    let channels: Vec<Value> = dedup
        .into_iter()
        .map(|(channel_id, message_id)| {
            json!({
                "channel_id": channel_id,
                "message_id": message_id,
                "read_state_type": 0,
            })
        })
        .collect();
    json!({
        "type": "BULK_ACK",
        "channels": channels,
    })
}

pub(super) struct ReadAllNotificationsButtonPlugin;

static READ_ALL_STATE: LazyLock<Mutex<ReadAllState>> =
    LazyLock::new(|| Mutex::new(ReadAllState::default()));

struct AckProgress {
    pending: AtomicUsize,
    failed: AtomicUsize,
}

fn finish_ack(progress: &AckProgress, unread: usize) {
    if progress.pending.fetch_sub(1, Ordering::AcqRel) != 1 {
        return;
    }
    if progress.failed.load(Ordering::Acquire) == 0 {
        log::info!("read all: acked {unread} channels");
        actions::toast("Marked all servers as read", ToastKind::Success);
    } else {
        actions::toast("Could not mark all servers as read", ToastKind::Error);
    }
}

fn send_chunk(chunk: Vec<(u64, u64)>, progress: Arc<AckProgress>, unread: usize) {
    let body = ack_bulk_body(&chunk);
    let on_reply = {
        let progress = Arc::clone(&progress);
        move |result: Result<RestResponse, RestError>| {
            match result {
                Ok(response) if (200..300).contains(&response.status) => READ_ALL_STATE
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .mark_acked(&chunk),
                Ok(response) => {
                    log::warn!("read all: ack-bulk answered status {}", response.status);
                    progress.failed.fetch_add(1, Ordering::AcqRel);
                }
                Err(err) => {
                    log::warn!("read all: ack-bulk failed: {err:?}");
                    progress.failed.fetch_add(1, Ordering::AcqRel);
                }
            }
            finish_ack(&progress, unread);
        }
    };
    if !actions::rest(Method::Post, "/read-states/ack-bulk", Some(body), on_reply) {
        log::warn!("read all: ack-bulk request was not queued");
        progress.failed.fetch_add(1, Ordering::AcqRel);
        finish_ack(&progress, unread);
    }
}

fn ack_unread_channels(unread: Vec<(u64, u64)>) {
    log::info!("read all: ack-bulk fallback with {} unread channels", unread.len());
    if unread.is_empty() {
        actions::toast("Nothing to mark as read", ToastKind::Plain);
        return;
    }
    let total = unread.len();
    let progress = Arc::new(AckProgress {
        pending: AtomicUsize::new(unread.chunks(ACK_BULK_CHUNK).count()),
        failed: AtomicUsize::new(0),
    });
    for chunk in unread.chunks(ACK_BULK_CHUNK) {
        send_chunk(chunk.to_vec(), Arc::clone(&progress), total);
    }
}

fn read_all() {
    let (ready, guild_ids, unread) = {
        let state = READ_ALL_STATE.lock().unwrap_or_else(PoisonError::into_inner);
        (state.is_ready(), state.guild_ids(), state.unread())
    };
    if !ready {
        log::warn!("read all: no READY seen since the plugin was enabled, restart Discord");
        actions::toast("Restart Discord to load your read states", ToastKind::Error);
        return;
    }
    log::info!(
        "read all: {} guilds and {} gateway-unread channels known",
        guild_ids.len(),
        unread.len()
    );
    if !guild_ids.is_empty() && actions::mark_guilds_read(&guild_ids) {
        log::info!("read all: queued native mark-guilds-read for {} guilds", guild_ids.len());
        actions::toast("Marked all servers as read", ToastKind::Success);
        return;
    }
    if !guild_ids.is_empty() {
        log::warn!("read all: native mark-guilds-read was not queued");
    }
    ack_unread_channels(unread);
}

impl NativePlugin for ReadAllNotificationsButtonPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &READ_ALL_NOTIFICATIONS_BUTTON_SPEC
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        READ_ALL_TARGETS
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        READ_ALL_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reset();
    }

    fn on_gateway_event(&self, event: &str, data: &Value, _ctx: &PluginContext<'_>) {
        let mut state = READ_ALL_STATE.lock().unwrap_or_else(PoisonError::into_inner);
        state.apply(event, data);
        if event == "READY" {
            log::info!(
                "read all: tracking {} guild channels from READY",
                state.tracked_channels()
            );
        }
    }

    fn on_ui(&self, node: &mut UiNode<'_>, _ctx: &PluginContext<'_>) {
        if node.target() == RAIL {
            node.insert(0, &Ui::button("Read All", UiAction::new(READ_ALL, 0)));
        }
    }

    fn on_ui_action(&self, action: UiAction, _ctx: &PluginContext<'_>) {
        if action.key == READ_ALL {
            read_all();
        }
    }
}


// ---------------------------------------------------------------------------
// 16. SortFriendRequests
// ---------------------------------------------------------------------------

static SORT_FRIEND_REQUESTS_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "showDates",
    label: "Show Dates",
    description: "Show dates on friend requests",
    kind: SettingKind::Bool { default: false },
    requires_restart: true,
}];

pub static SORT_FRIEND_REQUESTS_SPEC: PluginSpec = PluginSpec {
    id: "sortFriendRequests",
    name: "SortFriendRequests",
    description: "Sorts friend requests by date of receipt",
    authors: &["GibsonHF"],
    tags: &["Friends", "Organisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: SORT_FRIEND_REQUESTS_SETTINGS,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FriendRequestEntry {
    pub user_id: String,
    pub username: String,
    pub since_ms: Option<u64>,
}

/// Converts a UTC Unix timestamp in milliseconds to `(year, month, day)`.
fn epoch_ms_to_ymd(ms: u64) -> (i64, u32, u32) {
    let days = (ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

/// Sorts friend requests newest-first by receipt timestamp (`since_ms`), putting missing dates last.
pub fn sort_friend_requests(entries: &mut [FriendRequestEntry]) {
    entries.sort_by(|a, b| match (a.since_ms, b.since_ms) {
        (Some(ta), Some(tb)) => tb.cmp(&ta).then_with(|| a.user_id.cmp(&b.user_id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.user_id.cmp(&b.user_id),
    });
}

/// Formats a friend request subtitle honoring `showDates`.
pub fn format_friend_request_label(entry: &FriendRequestEntry, ctx: &PluginContext<'_>) -> String {
    if ctx.bool("showDates") {
        if let Some(ms) = entry.since_ms {
            let (year, month, day) = epoch_ms_to_ymd(ms);
            return format!("{} - {year:04}-{month:02}-{day:02}", entry.username);
        }
    }
    entry.username.clone()
}

pub(super) struct SortFriendRequestsPlugin;

impl NativePlugin for SortFriendRequestsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SORT_FRIEND_REQUESTS_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        friend_rows::set_wanted(true);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        friend_rows::set_wanted(false);
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        if !ctx.bool("showDates") {
            return None;
        }
        Some(
            "/* Phencord: SortFriendRequests */\n\
             .vc-sort-friend-requests-date {\n\
               display: inline-flex;\n\
               align-items: center;\n\
               gap: 4px;\n\
               font-size: 12px;\n\
               opacity: 0.78;\n\
             }\n"
            .to_owned(),
        )
    }
}
