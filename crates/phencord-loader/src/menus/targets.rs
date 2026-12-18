//! Pipeline 1 target capture state (with freshness and latest-builder guards) and
//! locale-independent root-menu classification helpers.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::Instant;

use crate::plugins::api::menus::{MenuKind, MenuTarget};

use super::layout;
use super::registry::normalize_menu_label;

/// Maximum age (ms) a captured Pipeline 1 builder target stays valid before expiring, preventing
/// stale IDs from leaking into later unhooked menu variants (e.g. DM or server-header menus).
pub(super) const TARGET_FRESHNESS_MS: u64 = 2_000;

static MONO_EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
static CAPTURE_SEQ: AtomicU64 = AtomicU64::new(0);

static LAST_MSG_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_MSG_TS_MS: AtomicU64 = AtomicU64::new(0);
static LAST_MSG_ID: AtomicU64 = AtomicU64::new(0);
static LAST_MSG_CHANNEL: AtomicU64 = AtomicU64::new(0);
static LAST_MSG_AUTHOR: AtomicU64 = AtomicU64::new(0);

static LAST_GUILD_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_GUILD_TS_MS: AtomicU64 = AtomicU64::new(0);
static LAST_GUILD_ID: AtomicU64 = AtomicU64::new(0);

static LAST_CHANNEL_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_CHANNEL_TS_MS: AtomicU64 = AtomicU64::new(0);
static LAST_CHANNEL_ID: AtomicU64 = AtomicU64::new(0);

static LAST_ROLE_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_ROLE_TS_MS: AtomicU64 = AtomicU64::new(0);
static LAST_ROLE_ID: AtomicU64 = AtomicU64::new(0);

static LAST_SEARCH_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_SEARCH_TS_MS: AtomicU64 = AtomicU64::new(0);
static LAST_SEARCH_MSG: AtomicU64 = AtomicU64::new(0);
static LAST_SEARCH_CHANNEL: AtomicU64 = AtomicU64::new(0);
static LAST_SEARCH_GUILD: AtomicU64 = AtomicU64::new(0);
static LAST_SEARCH_AUTHOR: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    // Bias past `TARGET_FRESHNESS_MS` so valid timestamps are always non-zero (`0` = never
    // captured) and synthetic expired timestamps (`1`) are always stale even right after startup.
    (MONO_EPOCH.elapsed().as_millis() as u64).saturating_add(TARGET_FRESHNESS_MS + 10)
}

fn is_fresh_latest(seq: u64, ts_ms: u64, now: u64) -> bool {
    let latest = CAPTURE_SEQ.load(Ordering::Acquire);
    seq != 0 && seq == latest && ts_ms != 0 && now.saturating_sub(ts_ms) <= TARGET_FRESHNESS_MS
}

/// Summary extracted from a root Pipeline 1 menu slice (`&[app_api::menu::MenuItem]`).
#[derive(Default)]
pub(super) struct AppMenuSummary {
    pub(super) existing_ids: HashSet<String>,
    pub(super) existing_labels: HashSet<String>,
    pub(super) has_msg_action: bool,
    pub(super) has_chat_image_action: bool,
    pub(super) has_guild_action: bool,
    pub(super) has_named_item_ids: bool,
}

/// Classifies a root Pipeline 1 menu using stable non-localized item IDs first (`Message`,
/// `ChatImage`, `Guild`) and fresh latest-builder captures for auto-ID menus (`Role`,
/// `SearchResult`, `Channel`) so classification works across all Discord UI locales and refuses
/// stale targets from earlier menus.
pub(super) fn classify_app_menu(summary: &AppMenuSummary, item_count: usize) -> Vec<MenuTarget> {
    let now = now_ms();

    if summary.has_msg_action {
        let fresh = is_fresh_latest(
            LAST_MSG_SEQ.load(Ordering::Acquire),
            LAST_MSG_TS_MS.load(Ordering::Acquire),
            now,
        );
        let (mid, ch, author) = if fresh {
            (
                LAST_MSG_ID.load(Ordering::Acquire),
                LAST_MSG_CHANNEL.load(Ordering::Acquire),
                LAST_MSG_AUTHOR.load(Ordering::Acquire),
            )
        } else {
            (0, 0, 0)
        };
        let make = |kind: MenuKind| MenuTarget {
            kind,
            message_id: (mid != 0).then_some(mid),
            channel_id: (ch != 0).then_some(ch),
            guild_id: None,
            user_id: (author != 0).then_some(author),
            role_id: None,
            url: None,
            menu_id: None,
        };
        let mut out = vec![make(MenuKind::Message)];
        if summary.has_chat_image_action {
            out.push(make(MenuKind::ChatImage));
        }
        return out;
    }

    if summary.has_guild_action {
        let fresh = is_fresh_latest(
            LAST_GUILD_SEQ.load(Ordering::Acquire),
            LAST_GUILD_TS_MS.load(Ordering::Acquire),
            now,
        );
        let gid = if fresh {
            LAST_GUILD_ID.load(Ordering::Acquire)
        } else {
            0
        };
        let mut t = MenuTarget::new(MenuKind::Guild);
        t.guild_id = (gid != 0).then_some(gid);
        return vec![t];
    }

    // Auto-ID menus (`Role`, `SearchResult`, `Channel`) have `id = None` on their native items.
    // Requiring `!has_named_item_ids` + `is_fresh_latest` prevents stale IDs or unrelated named
    // menus from ever matching, while working cleanly in every Discord locale.
    if !summary.has_named_item_ids {
        if item_count <= 8
            && is_fresh_latest(
                LAST_ROLE_SEQ.load(Ordering::Acquire),
                LAST_ROLE_TS_MS.load(Ordering::Acquire),
                now,
            )
        {
            let rid = LAST_ROLE_ID.load(Ordering::Acquire);
            if rid != 0 {
                let mut t = MenuTarget::new(MenuKind::Role);
                t.role_id = Some(rid);
                return vec![t];
            }
        }

        if is_fresh_latest(
            LAST_SEARCH_SEQ.load(Ordering::Acquire),
            LAST_SEARCH_TS_MS.load(Ordering::Acquire),
            now,
        ) {
            let mid = LAST_SEARCH_MSG.load(Ordering::Acquire);
            let ch = LAST_SEARCH_CHANNEL.load(Ordering::Acquire);
            let gid = LAST_SEARCH_GUILD.load(Ordering::Acquire);
            let author = LAST_SEARCH_AUTHOR.load(Ordering::Acquire);
            if mid != 0 || ch != 0 {
                return vec![MenuTarget {
                    kind: MenuKind::SearchResult,
                    message_id: (mid != 0).then_some(mid),
                    channel_id: (ch != 0).then_some(ch),
                    guild_id: (gid != 0).then_some(gid),
                    user_id: (author != 0).then_some(author),
                    role_id: None,
                    url: None,
                    menu_id: None,
                }];
            }
        }

        if is_fresh_latest(
            LAST_CHANNEL_SEQ.load(Ordering::Acquire),
            LAST_CHANNEL_TS_MS.load(Ordering::Acquire),
            now,
        ) {
            let ch = LAST_CHANNEL_ID.load(Ordering::Acquire);
            if ch != 0 {
                let mut t = MenuTarget::new(MenuKind::Channel);
                t.channel_id = Some(ch);
                return vec![t];
            }
        }
    }

    Vec::new()
}

/// Scans a root `&[app_api::menu::MenuItem]` slice to collect existing IDs, normalized labels,
/// and non-localized structural menu classification signals.
///
/// # Safety
/// `items_ptr` must point to `items_len` valid `0x210`-byte `app_api::menu::MenuItem` values.
#[cfg_attr(
    not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    )),
    allow(dead_code)
)]
pub(super) unsafe fn inspect_app_items(items_ptr: *const u8, items_len: usize) -> AppMenuSummary {
    let mut sum = AppMenuSummary::default();
    let stride = layout::app_item_stride();
    for i in 0..items_len {
        // SAFETY: caller guarantees `items_ptr` holds `items_len` contiguous `stride`-byte items.
        unsafe {
            let it = items_ptr.add(i * stride);
            let tag = it.cast::<u64>().read();
            let (label_off, id_off) = match tag {
                2 => (0xB0usize, 0xC8usize),        // MenuItem::Action (MenuItemMeta @ +0x20)
                0 | 1 | 3 => (0xC0usize, 0xD8usize), // MenuItem::Submenu (MenuItemMeta @ +0x30)
                _ => continue,
            };
            if let Some(id) = layout::read_shared_str(it.add(id_off)) {
                if !id.is_empty() {
                    sum.has_named_item_ids = true;
                    sum.existing_ids.insert(id.to_owned());
                }
                if tag == 2 {
                    match id {
                        "reply" | "add-reaction" | "copy-text" | "forward" => {
                            sum.has_msg_action = true;
                        }
                        "copy-image" | "save-image" => sum.has_chat_image_action = true,
                        "mark-guild-read"
                        | "invite-people"
                        | "mute-guild"
                        | "unmute-guild"
                        | "guild-notifications"
                        | "guild-settings"
                        | "leave" => sum.has_guild_action = true,
                        _ => {}
                    }
                }
            }
            if let Some(label) = layout::read_shared_str(it.add(label_off)) {
                let norm = normalize_menu_label(label);
                if !norm.is_empty() {
                    sum.existing_labels.insert(norm);
                }
            }
        }
    }
    sum
}

pub(super) fn record_msg_target(mid: u64, ch: u64, author: u64) {
    LAST_MSG_ID.store(mid, Ordering::Release);
    LAST_MSG_CHANNEL.store(ch, Ordering::Release);
    LAST_MSG_AUTHOR.store(author, Ordering::Release);
    LAST_MSG_TS_MS.store(now_ms(), Ordering::Release);
    LAST_MSG_SEQ.store(
        CAPTURE_SEQ.fetch_add(1, Ordering::Relaxed) + 1,
        Ordering::Release,
    );
}

pub(super) fn record_guild_target(guild_id: u64) {
    LAST_GUILD_ID.store(guild_id, Ordering::Release);
    LAST_GUILD_TS_MS.store(now_ms(), Ordering::Release);
    LAST_GUILD_SEQ.store(
        CAPTURE_SEQ.fetch_add(1, Ordering::Relaxed) + 1,
        Ordering::Release,
    );
}

pub(super) fn record_channel_target(channel_id: u64) {
    LAST_CHANNEL_ID.store(channel_id, Ordering::Release);
    LAST_CHANNEL_TS_MS.store(now_ms(), Ordering::Release);
    LAST_CHANNEL_SEQ.store(
        CAPTURE_SEQ.fetch_add(1, Ordering::Relaxed) + 1,
        Ordering::Release,
    );
}

pub(super) fn record_role_target(role_id: u64) {
    LAST_ROLE_ID.store(role_id, Ordering::Release);
    LAST_ROLE_TS_MS.store(now_ms(), Ordering::Release);
    LAST_ROLE_SEQ.store(
        CAPTURE_SEQ.fetch_add(1, Ordering::Relaxed) + 1,
        Ordering::Release,
    );
}

pub(super) fn record_search_target(mid: u64, ch: u64, gid: u64, author: u64) {
    LAST_SEARCH_MSG.store(mid, Ordering::Release);
    LAST_SEARCH_CHANNEL.store(ch, Ordering::Release);
    LAST_SEARCH_GUILD.store(gid, Ordering::Release);
    LAST_SEARCH_AUTHOR.store(author, Ordering::Release);
    LAST_SEARCH_TS_MS.store(now_ms(), Ordering::Release);
    LAST_SEARCH_SEQ.store(
        CAPTURE_SEQ.fetch_add(1, Ordering::Relaxed) + 1,
        Ordering::Release,
    );
}

#[cfg(test)]
pub(super) fn expire_guild_target_for_tests() {
    LAST_GUILD_TS_MS.store(1, Ordering::Release);
}

#[cfg(test)]
pub(super) fn reset_targets_for_tests() {
    CAPTURE_SEQ.store(0, Ordering::Release);
    LAST_MSG_SEQ.store(0, Ordering::Release);
    LAST_MSG_TS_MS.store(0, Ordering::Release);
    LAST_MSG_ID.store(0, Ordering::Release);
    LAST_MSG_CHANNEL.store(0, Ordering::Release);
    LAST_MSG_AUTHOR.store(0, Ordering::Release);
    LAST_GUILD_SEQ.store(0, Ordering::Release);
    LAST_GUILD_TS_MS.store(0, Ordering::Release);
    LAST_GUILD_ID.store(0, Ordering::Release);
    LAST_CHANNEL_SEQ.store(0, Ordering::Release);
    LAST_CHANNEL_TS_MS.store(0, Ordering::Release);
    LAST_CHANNEL_ID.store(0, Ordering::Release);
    LAST_ROLE_SEQ.store(0, Ordering::Release);
    LAST_ROLE_TS_MS.store(0, Ordering::Release);
    LAST_ROLE_ID.store(0, Ordering::Release);
    LAST_SEARCH_SEQ.store(0, Ordering::Release);
    LAST_SEARCH_TS_MS.store(0, Ordering::Release);
    LAST_SEARCH_MSG.store(0, Ordering::Release);
    LAST_SEARCH_CHANNEL.store(0, Ordering::Release);
    LAST_SEARCH_GUILD.store(0, Ordering::Release);
    LAST_SEARCH_AUTHOR.store(0, Ordering::Release);
}
