use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::plugins::api::actions::{self, StoreChannel};
use crate::plugins::api::{
    PluginContext, Ui, UiAction, UiColor, UiLength, UiNode, UiStyle, UiTarget,
};

const APP_BODY: UiTarget = UiTarget::Id("app-body");
const RAIL_NAV: UiTarget = UiTarget::Id("rail-nav");
const RAIL_NAV_FALLBACK_WIDTH: f32 = 72.0;
const RAIL_FALLBACK_BACKGROUND: u32 = 0x1e1f22;
const FOLDER_FACE: UiTarget = UiTarget::Id("mana_gpui::components::blob_mask::BlobMask");
const GUILD_TILE: UiTarget = UiTarget::Id("guild");
const FOLDER: UiTarget = UiTarget::Id("folder");
const FOLDER_ITEMS: UiTarget = UiTarget::Id("folder-items");

pub(super) const SIDEBAR_TARGETS: &[UiTarget] =
    &[APP_BODY, RAIL_NAV, FOLDER_FACE, GUILD_TILE, FOLDER_ITEMS];

const MAX_TILES: usize = 200;
const OPEN_GUILD_ACTION: u32 = 0xbf01;
const TEXT_CHANNEL: u8 = 0;
const ANNOUNCEMENT_CHANNEL: u8 = 5;
const TILE_SIZE: f32 = 48.0;
const COLUMN_WIDTH: f32 = 64.0;
const REFRESH_GAP: Duration = Duration::from_millis(300);
const ASK_COOLDOWN: Duration = Duration::from_secs(10);

static INSERT_FAILED_LOGGED: AtomicBool = AtomicBool::new(false);
static NAVIGATE_FAILED_LOGGED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq, Eq)]
struct GuildInfo {
    name: String,
    icon: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Tile {
    guild_id: u64,
    name: String,
    icon: Option<String>,
}

#[derive(Default)]
struct SidebarState {
    guilds: HashMap<u64, GuildInfo>,
    folders: BTreeMap<u64, Vec<u64>>,
    rendered: Vec<Tile>,
    shown: BTreeSet<u64>,
    asked: HashMap<u64, Instant>,
    anchored: bool,
    rail_width: Option<f32>,
    rail_background: Option<u32>,
    last_request: Option<Instant>,
}

impl SidebarState {
    fn tiles(&self) -> Vec<Tile> {
        self.folders
            .values()
            .flatten()
            .take(MAX_TILES)
            .map(|&guild_id| {
                let info = self.guilds.get(&guild_id);
                Tile {
                    guild_id,
                    name: info.map(|g| g.name.clone()).unwrap_or_default(),
                    icon: info.and_then(|g| g.icon.clone()),
                }
            })
            .collect()
    }

    fn unknown_guilds(&mut self, tiles: &[Tile]) -> Vec<u64> {
        let mut wanted = Vec::new();
        for tile in tiles.iter().filter(|t| t.name.is_empty() && t.icon.is_none()) {
            let fresh = self
                .asked
                .get(&tile.guild_id)
                .is_none_or(|at| at.elapsed() >= ASK_COOLDOWN);
            if fresh {
                self.asked.insert(tile.guild_id, Instant::now());
                wanted.push(tile.guild_id);
            }
        }
        wanted
    }

    fn expand(&mut self, folder_id: u64) {
        self.folders.entry(folder_id).or_default();
    }

    fn collapse(&mut self, folder_id: u64) {
        self.folders.remove(&folder_id);
        self.shown.remove(&folder_id);
    }

    fn visible_folders(&self) -> BTreeSet<u64> {
        let mut used = 0;
        let mut visible = BTreeSet::new();
        for (&folder_id, members) in &self.folders {
            if members.is_empty() {
                continue;
            }
            used += members.len();
            if used > MAX_TILES {
                break;
            }
            visible.insert(folder_id);
        }
        visible
    }

    fn record_insert(&mut self, inserted: bool) -> bool {
        let shown = if inserted {
            self.visible_folders()
        } else {
            BTreeSet::new()
        };
        std::mem::replace(&mut self.shown, shown) != self.shown
    }

    fn rail_width(&self) -> f32 {
        self.rail_width.unwrap_or(RAIL_NAV_FALLBACK_WIDTH)
    }

    fn rail_background(&self) -> u32 {
        self.rail_background.unwrap_or(RAIL_FALLBACK_BACKGROUND)
    }

    fn hides(&self, folder_id: u64) -> bool {
        self.shown.contains(&folder_id)
    }

    fn stop_hiding(&mut self) {
        self.shown.clear();
    }

    fn add_member(&mut self, folder_id: u64, guild_id: u64) {
        let members = self.folders.entry(folder_id).or_default();
        if !members.contains(&guild_id) {
            members.push(guild_id);
        }
    }

    fn apply_gateway(&mut self, event: &str, data: &Value) {
        match event {
            "READY" => {
                self.guilds.clear();
                for guild in data
                    .get("guilds")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    self.upsert_guild(guild);
                }
            }
            "GUILD_CREATE" | "GUILD_UPDATE" => self.upsert_guild(data),
            "GUILD_DELETE" if data.get("unavailable").and_then(Value::as_bool) != Some(true) => {
                if let Some(id) = guild_id_of(data) {
                    self.guilds.remove(&id);
                }
            }
            _ => {}
        }
    }

    fn upsert_guild(&mut self, guild: &Value) {
        let Some(id) = guild_id_of(guild) else {
            return;
        };
        let props = guild.get("properties");
        let text = |key: &str| {
            guild
                .get(key)
                .or_else(|| props.and_then(|p| p.get(key)))
                .and_then(Value::as_str)
        };
        let icon = text("icon").map(str::to_owned);
        let name = text("name").unwrap_or_default().to_owned();
        self.set_guild(id, name, icon);
    }

    fn set_guild(&mut self, id: u64, name: String, icon: Option<String>) {
        let icon = icon.filter(|hash| is_icon_hash(hash));
        let name = if name.is_empty() {
            self.guilds
                .get(&id)
                .map(|g| g.name.clone())
                .unwrap_or_default()
        } else {
            name
        };
        self.guilds.insert(id, GuildInfo { name, icon });
    }

    fn is_stale(&self) -> bool {
        self.anchored && self.tiles() != self.rendered
    }

    fn take_refresh_slot(&mut self) -> bool {
        if !self.is_stale() {
            return false;
        }
        let due = self
            .last_request
            .is_none_or(|at| at.elapsed() >= REFRESH_GAP);
        if due {
            self.last_request = Some(Instant::now());
        }
        due
    }
}

static STATE: LazyLock<Mutex<SidebarState>> =
    LazyLock::new(|| Mutex::new(SidebarState::default()));

fn with_state<R>(f: impl FnOnce(&mut SidebarState) -> R) -> R {
    f(&mut STATE.lock().unwrap_or_else(PoisonError::into_inner))
}

fn guild_id_of(value: &Value) -> Option<u64> {
    value.get("id")?.as_str()?.parse().ok()
}

fn is_icon_hash(hash: &str) -> bool {
    !hash.is_empty() && hash.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn icon_url(guild_id: u64, hash: &str) -> String {
    format!("https://cdn.discordapp.com/icons/{guild_id}/{hash}.png?size=96")
}

fn circle_style() -> UiStyle {
    UiStyle::new()
        .width(UiLength::Px(TILE_SIZE))
        .height(UiLength::Px(TILE_SIZE))
        .corner_radius(TILE_SIZE / 2.0)
        .background(UiColor::Rgb(0x4e5058))
}

fn tile_ui(tile: &Tile) -> Ui {
    if let Some(hash) = &tile.icon {
        return Ui::avatar(icon_url(tile.guild_id, hash), TILE_SIZE);
    }
    match tile.name.chars().next() {
        Some(first) => Ui::text(first.to_uppercase().collect::<String>())
            .size(18.0)
            .weight(600.0)
            .styled(circle_style().padding(12.0, 0.0, 0.0, 18.0)),
        None => Ui::column(0.0, Vec::new()).styled(circle_style()),
    }
}

fn clickable_tile(tile: &Tile) -> Ui {
    tile_ui(tile)
        .clickable(UiAction::new(OPEN_GUILD_ACTION, tile.guild_id))
        .styled(UiStyle::new().flex_shrink(0.0))
}

fn sidebar_ui(tiles: &[Tile], left: f32, background: u32) -> Ui {
    Ui::scroll_column(8.0, tiles.iter().map(clickable_tile).collect()).styled(
        UiStyle::new()
            .width(UiLength::Px(COLUMN_WIDTH))
            .padding(8.0, 8.0, 8.0, 8.0)
            .background(UiColor::Rgb(background))
            .flex_shrink(0.0)
            .absolute(0.0, 0.0, 0.0, left)
            .occlude(),
    )
}

fn request_guild_info(ids: Vec<u64>) {
    if ids.is_empty() {
        return;
    }
    actions::read(
        move |view| {
            ids.into_iter()
                .filter_map(|id| view.guild(id))
                .map(|guild| (guild.id, guild.name, guild.icon))
                .collect::<Vec<_>>()
        },
        |found| {
            let Some(found) = found.filter(|found| !found.is_empty()) else {
                return;
            };
            with_state(|state| {
                for (id, name, icon) in found {
                    state.set_guild(id, name, icon);
                }
            });
            crate::ui_tap::request_refresh();
        },
    );
}

pub(super) fn ingest_gateway(event: &str, data: &Value, ctx: &PluginContext<'_>) {
    let wanted = with_state(|state| {
        state.apply_gateway(event, data);
        state.take_refresh_slot()
    });
    if wanted {
        ctx.refresh_ui();
    }
}

fn warn_once(logged: &AtomicBool, message: &str) {
    if !logged.swap(true, Ordering::Relaxed) {
        log::warn!("{message}");
    }
}

fn first_channel(channels: &[StoreChannel]) -> Option<u64> {
    let category_rank = |channel: &StoreChannel| {
        channel
            .parent_id
            .and_then(|parent| channels.iter().find(|c| c.id == parent))
            .map_or(0, |category| u64::from(category.position) + 1)
    };
    channels
        .iter()
        .filter(|c| c.kind == TEXT_CHANNEL || c.kind == ANNOUNCEMENT_CHANNEL)
        .min_by_key(|c| (category_rank(c), c.position, c.id))
        .map(|c| c.id)
}

pub(super) fn open_guild(action: UiAction) {
    if action.key != OPEN_GUILD_ACTION {
        return;
    }
    let guild_id = action.arg;
    let queued = actions::read(
        move |view| {
            let channels: Vec<StoreChannel> = view
                .guild(guild_id)
                .map(|guild| {
                    guild
                        .channel_ids
                        .into_iter()
                        .filter_map(|id| view.channel(id))
                        .collect()
                })
                .unwrap_or_default();
            first_channel(&channels)
        },
        move |found| {
            let Some(channel_id) = found.flatten() else {
                warn_once(
                    &NAVIGATE_FAILED_LOGGED,
                    "better folders sidebar: no channel to open for the clicked server",
                );
                return;
            };
            let route = format!("/channels/{guild_id}/{channel_id}");
            let status = actions::navigate(&route, move |guild, channel| {
                guild == Some(guild_id) && channel == channel_id
            });
            if !status.is_queued() {
                warn_once(
                    &NAVIGATE_FAILED_LOGGED,
                    "better folders sidebar: navigating to the clicked server was refused",
                );
            }
        },
    );
    if !queued {
        warn_once(
            &NAVIGATE_FAILED_LOGGED,
            "better folders sidebar: could not read the clicked server's channels",
        );
    }
}

pub(super) fn reset() {
    with_state(|state| *state = SidebarState::default());
}

pub(super) fn on_ui(node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
    let sidebar = ctx.bool("sidebar");
    let target = node.target();
    if target == RAIL_NAV {
        let width = node.width_px();
        with_state(|state| {
            if let Some(px) = width {
                state.rail_width = Some(px);
            }
            if let Some(color) = node.background() {
                state.rail_background = Some(color);
            }
        });
        return;
    }
    if !sidebar {
        with_state(SidebarState::stop_hiding);
        return;
    }
    if target == APP_BODY {
        render(node, ctx);
        return;
    }
    if target == FOLDER_ITEMS {
        hide_folder_items(node);
        return;
    }
    if target == FOLDER_FACE {
        observe_folder_face(node);
    } else if target == GUILD_TILE {
        observe_guild_tile(node);
    } else {
        return;
    }
    if with_state(SidebarState::take_refresh_slot) {
        ctx.refresh_ui();
    }
}

fn observe_folder_face(node: &UiNode<'_>) {
    if !node.has_ancestor(FOLDER) {
        return;
    }
    let Some(folder_id) = node.ancestor_number("folder") else {
        return;
    };
    match node.len() {
        0 => {}
        1 => with_state(|state| state.expand(folder_id)),
        _ => with_state(|state| state.collapse(folder_id)),
    }
}

fn observe_guild_tile(node: &mut UiNode<'_>) {
    let (Some(guild_id), Some(folder_id)) = (node.id_number(), node.ancestor_number("folder-items"))
    else {
        return;
    };
    let hidden = with_state(|state| {
        state.add_member(folder_id, guild_id);
        state.hides(folder_id)
    });
    if hidden {
        node.hide();
    }
}

fn hide_folder_items(node: &mut UiNode<'_>) {
    let Some(folder_id) = node.id_number() else {
        return;
    };
    if with_state(|state| state.hides(folder_id)) {
        node.hide();
    }
}

fn render(node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
    let (tiles, unknown) = with_state(|state| {
        state.anchored = true;
        state.rendered = state.tiles();
        let tiles = state.rendered.clone();
        let unknown = state.unknown_guilds(&tiles);
        (tiles, unknown)
    });
    request_guild_info(unknown);
    let len = node.len();
    if len != 1 || tiles.is_empty() {
        return;
    }
    let (left, background) = with_state(|state| (state.rail_width(), state.rail_background()));
    let inserted = node.insert(len, &sidebar_ui(&tiles, left, background));
    if !inserted {
        warn_once(
            &INSERT_FAILED_LOGGED,
            "better folders sidebar: could not insert the column, rendering nothing",
        );
    }
    if with_state(|state| state.record_insert(inserted)) {
        ctx.refresh_ui();
    }
}

#[cfg(test)]
#[path = "tests_sidebar.rs"]
mod tests;
