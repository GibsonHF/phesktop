//! Live Discord `State` store reader and server-picker state for `ServerInfo`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, PoisonError, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::plugins::api::actions::{self, StoreGuild, StoreView};
use crate::plugins::api::menus::{self, MenuItemSpec, MenuKind};
use crate::plugins::api::snowflake_timestamp_ms;

use super::server_and_diagnostics::{ServerInfoSummary, LIVE_SERVER_INFO};

const REFRESH_DEBOUNCE_MS: u64 = 3_000;

/// Extra guild metadata populated from Discord's live `State` store (owner username, join time, locale).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerInfoExtra {
    pub owner_name: Option<String>,
    pub joined_at_ms: Option<u64>,
    pub preferred_locale: Option<String>,
}

static SERVER_INFO_ACTIVE: AtomicBool = AtomicBool::new(false);
static LAST_STORE_REFRESH_MS: AtomicU64 = AtomicU64::new(0);
static SELECTED_SERVER_ID: LazyLock<RwLock<Option<String>>> = LazyLock::new(|| RwLock::new(None));
static LIVE_SERVER_EXTRAS: LazyLock<RwLock<BTreeMap<String, ServerInfoExtra>>> =
    LazyLock::new(|| RwLock::new(BTreeMap::new()));

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn cdn_asset_url(kind: &str, guild_id: &str, hash: Option<&str>) -> Option<String> {
    let h = hash?.trim();
    if h.is_empty() || !h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let ext = if h.starts_with("a_") { "gif" } else { "png" };
    Some(format!("https://cdn.discordapp.com/{kind}/{guild_id}/{h}.{ext}?size=1024"))
}

/// Converts a live `StoreGuild` + role count + optional owner display name into `ServerInfoSummary`.
pub fn summary_from_store_guild(
    guild: &StoreGuild,
    role_count: usize,
    owner_name: Option<String>,
) -> (ServerInfoSummary, ServerInfoExtra) {
    let id = guild.id.to_string();
    let name = if guild.name.trim().is_empty() {
        format!("Server {id}")
    } else {
        guild.name.clone()
    };
    let owner_id = (guild.owner_id != 0).then(|| guild.owner_id.to_string());
    let summary = ServerInfoSummary {
        id: id.clone(),
        name,
        owner_id,
        created_at_ms: snowflake_timestamp_ms(&id),
        verification_level: "None",
        boost_tier: u64::from(guild.premium_tier),
        boost_count: 0,
        member_count: guild.member_count,
        channel_count: guild.channel_ids.len(),
        role_count,
        emoji_count: 0,
        icon_url: cdn_asset_url("icons", &id, guild.icon.as_deref()),
        banner_url: cdn_asset_url("banners", &id, guild.banner.as_deref()),
        features: Vec::new(),
    };
    let extra = ServerInfoExtra {
        owner_name: owner_name.filter(|s| !s.trim().is_empty()),
        joined_at_ms: guild.joined_at_ms,
        preferred_locale: (!guild.preferred_locale.trim().is_empty())
            .then(|| guild.preferred_locale.clone()),
    };
    (summary, extra)
}

/// Collects owned summaries for every guild currently present in Discord's `State` store.
pub(super) fn collect_guilds_from_view(
    view: &StoreView<'_>,
) -> Vec<(ServerInfoSummary, ServerInfoExtra)> {
    let mut out = Vec::new();
    for gid in view.guild_ids().into_iter().take(64) {
        let Some(guild) = view.guild(gid) else {
            continue;
        };
        let roles_len = view.roles(gid).len();
        let owner_name = (guild.owner_id != 0)
            .then(|| view.user(guild.owner_id))
            .flatten()
            .map(|u| u.global_name.unwrap_or(u.username));
        out.push(summary_from_store_guild(&guild, roles_len, owner_name));
    }
    out
}

pub(super) fn set_server_info_active(active: bool) {
    SERVER_INFO_ACTIVE.store(active, Ordering::Release);
    if !active {
        LAST_STORE_REFRESH_MS.store(0, Ordering::Release);
        *SELECTED_SERVER_ID
            .write()
            .unwrap_or_else(PoisonError::into_inner) = None;
        LIVE_SERVER_EXTRAS
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// Schedules an asynchronous read of Discord's `State` store (`actions::read`) to populate
/// `ServerInfo` with accurate guild counts even after a local-cache start.
pub fn refresh_server_info_from_store() {
    if !SERVER_INFO_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    LAST_STORE_REFRESH_MS.store(now_ms(), Ordering::Release);
    crate::actions::with_plugin_scope("serverInfo", || {
        let _ = actions::read(collect_guilds_from_view, |res| {
            if !SERVER_INFO_ACTIVE.load(Ordering::Acquire) {
                return;
            }
            let Some(entries) = res else {
                return;
            };
            let mut changed = false;
            {
                let mut map = LIVE_SERVER_INFO
                    .write()
                    .unwrap_or_else(PoisonError::into_inner);
                let mut extras = LIVE_SERVER_EXTRAS
                    .write()
                    .unwrap_or_else(PoisonError::into_inner);
                for (mut summary, extra) in entries {
                    if let Some(prev) = map.get(&summary.id) {
                        if summary.verification_level == "None"
                            && prev.verification_level != "None"
                        {
                            summary.verification_level = prev.verification_level;
                        }
                        if summary.boost_count == 0 {
                            summary.boost_count = prev.boost_count;
                        }
                        if summary.emoji_count == 0 {
                            summary.emoji_count = prev.emoji_count;
                        }
                        if summary.features.is_empty() && !prev.features.is_empty() {
                            summary.features = prev.features.clone();
                        }
                    }
                    if map.get(&summary.id) != Some(&summary)
                        || extras.get(&summary.id) != Some(&extra)
                    {
                        changed = true;
                    }
                    extras.insert(summary.id.clone(), extra);
                    map.insert(summary.id.clone(), summary);
                }
            }
            ensure_selected_server_valid();
            if changed {
                crate::native_input::schedule_ui_refresh();
            }
        });
    });
}

/// Debounced refresh called when the Phencord General page renders the `ServerInfo` card.
pub fn refresh_server_info_if_stale() {
    if !SERVER_INFO_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let now = now_ms();
    let prev = LAST_STORE_REFRESH_MS.load(Ordering::Acquire);
    if now.saturating_sub(prev) >= REFRESH_DEBOUNCE_MS {
        refresh_server_info_from_store();
    }
}

fn ensure_selected_server_valid() {
    let map = LIVE_SERVER_INFO
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    let mut sel = SELECTED_SERVER_ID
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let valid = sel.as_deref().is_some_and(|id| map.contains_key(id));
    if !valid {
        *sel = map
            .values()
            .min_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)))
            .map(|g| g.id.clone());
    }
}

/// Returns all known guilds sorted by name, plus the currently selected guild id and extra metadata.
pub fn server_info_picker_snapshot() -> (Vec<ServerInfoSummary>, Option<String>, BTreeMap<String, ServerInfoExtra>) {
    ensure_selected_server_valid();
    let mut guilds: Vec<ServerInfoSummary> = LIVE_SERVER_INFO
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .cloned()
        .collect();
    guilds.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    let selected = SELECTED_SERVER_ID
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let extras = LIVE_SERVER_EXTRAS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    (guilds, selected, extras)
}

/// Selects a guild id in the Phencord `ServerInfo` picker card.
pub fn select_server_info_guild(guild_id: &str) {
    let trimmed = guild_id.trim();
    if trimmed.is_empty() {
        return;
    }
    *SELECTED_SERVER_ID
        .write()
        .unwrap_or_else(PoisonError::into_inner) = Some(trimmed.to_owned());
}

/// Registers the native Guild context-menu `"Server Info"` item for `serverInfo`.
pub(super) fn register_server_info_menu() {
    menus::register_contributor("serverInfo", &[MenuKind::Guild], |target| {
        if target.guild_id.is_none() {
            return Vec::new();
        }
        vec![MenuItemSpec::action(
            "phencord-server-info",
            "Server Info",
            Some("CircleInformation"),
            "serverInfo",
            super::server_info_modal::OPEN,
        )]
    });
}
