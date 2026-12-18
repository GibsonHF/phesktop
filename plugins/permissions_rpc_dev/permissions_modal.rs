use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::Value;

use crate::plugins::api::actions::{self, Method};
use crate::plugins::api::menus::{self, MenuItemSpec, MenuKind};
use crate::plugins::api::{Ui, UiAction};

use super::permissions_viewer::{parse_permissions_bitfield, DISCORD_PERMISSIONS};

const PLUGIN_ID: &str = "permissionsViewer";
const OPEN_GUILD: u32 = 1;
const OPEN_CHANNEL: u32 = 2;
const SELECT_BASE: u32 = 100;
const MEMBER_NAME_CAP: usize = 25;

#[derive(Clone, Debug)]
struct Entry {
    id: u64,
    label: String,
    member: bool,
    allow: u64,
    deny: u64,
    granted: Option<u64>,
}

#[derive(Default)]
struct Viewer {
    generation: u64,
    header: String,
    entries: Vec<Entry>,
    selected: usize,
}

static VIEWER: LazyLock<Mutex<Viewer>> = LazyLock::new(|| Mutex::new(Viewer::default()));

fn with_viewer<R>(f: impl FnOnce(&mut Viewer) -> R) -> R {
    f(&mut VIEWER.lock().unwrap_or_else(PoisonError::into_inner))
}

pub(super) fn register_menus() {
    menus::register_contributor(PLUGIN_ID, &[MenuKind::Guild, MenuKind::Channel], |target| {
        let (key, id) = match target.kind {
            MenuKind::Guild => (OPEN_GUILD, target.guild_id),
            _ => (OPEN_CHANNEL, target.channel_id),
        };
        if id.is_none() {
            return Vec::new();
        }
        vec![MenuItemSpec::action(
            "perm-viewer-permissions",
            "View Permissions",
            Some("PrivacyAndSafety"),
            PLUGIN_ID,
            key,
        )]
    });
}

pub(super) fn handle_action(action: UiAction) {
    match action.key {
        OPEN_GUILD => open_guild(action.arg),
        OPEN_CHANNEL => open_channel(action.arg),
        key if key >= SELECT_BASE => {
            with_viewer(|viewer| viewer.selected = (key - SELECT_BASE) as usize);
            render();
        }
        _ => {}
    }
}

fn id_of(value: &Value, key: &str) -> Option<u64> {
    value.get(key)?.as_str()?.parse().ok()
}

fn bits_of(value: &Value, key: &str) -> u64 {
    value
        .get(key)
        .and_then(Value::as_str)
        .and_then(parse_permissions_bitfield)
        .unwrap_or(0)
}

fn begin(header: String) -> u64 {
    let generation = with_viewer(|viewer| {
        let generation = viewer.generation + 1;
        *viewer = Viewer {
            generation,
            header,
            ..Viewer::default()
        };
        generation
    });
    render();
    generation
}

fn if_current(generation: u64, f: impl FnOnce(&mut Viewer)) -> bool {
    with_viewer(|viewer| {
        if viewer.generation != generation {
            return false;
        }
        f(viewer);
        true
    })
}

fn role_entries(guild: &Value) -> Vec<(i64, Entry)> {
    guild
        .get("roles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|role| {
            let id = id_of(role, "id")?;
            let name = role.get("name")?.as_str()?.to_owned();
            let position = role.get("position").and_then(Value::as_i64).unwrap_or(0);
            Some((
                position,
                Entry {
                    id,
                    label: name,
                    member: false,
                    allow: 0,
                    deny: 0,
                    granted: Some(bits_of(role, "permissions")),
                },
            ))
        })
        .collect()
}

fn open_guild(guild_id: u64) {
    let generation = begin("Loading".to_owned());
    actions::rest_json(
        Method::Get,
        &format!("/guilds/{guild_id}"),
        None,
        move |guild| {
            let Some(guild) = guild else {
                if_current(generation, |viewer| viewer.header = "Unavailable".to_owned());
                render();
                return;
            };
            let mut roles = role_entries(&guild);
            roles.sort_by_key(|a| std::cmp::Reverse(a.0));
            let name = guild
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Server")
                .to_owned();
            if_current(generation, |viewer| {
                viewer.header = name;
                viewer.entries = roles.into_iter().map(|(_, entry)| entry).collect();
            });
            render();
        },
    );
}

fn open_channel(channel_id: u64) {
    let generation = begin("Loading".to_owned());
    actions::rest_json(
        Method::Get,
        &format!("/channels/{channel_id}"),
        None,
        move |channel| {
            let Some(channel) = channel else {
                if_current(generation, |viewer| viewer.header = "Unavailable".to_owned());
                render();
                return;
            };
            let name = channel
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Channel")
                .to_owned();
            let guild_id = id_of(&channel, "guild_id");
            let overwrites = channel
                .get("permission_overwrites")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let entries: Vec<Entry> = overwrites
                .iter()
                .filter_map(|overwrite| {
                    let id = id_of(overwrite, "id")?;
                    let member = overwrite.get("type").and_then(Value::as_u64) == Some(1);
                    Some(Entry {
                        id,
                        label: if member { "Unknown User" } else { "Unknown Role" }.to_owned(),
                        member,
                        allow: bits_of(overwrite, "allow"),
                        deny: bits_of(overwrite, "deny"),
                        granted: None,
                    })
                })
                .collect();
            let members: Vec<u64> = entries
                .iter()
                .filter(|entry| entry.member)
                .take(MEMBER_NAME_CAP)
                .map(|entry| entry.id)
                .collect();
            if_current(generation, |viewer| {
                viewer.header = name;
                viewer.entries = entries;
            });
            render();
            if let Some(guild_id) = guild_id {
                name_roles(generation, guild_id);
            }
            name_members(generation, members);
        },
    );
}

fn name_roles(generation: u64, guild_id: u64) {
    actions::rest_json(Method::Get, &format!("/guilds/{guild_id}"), None, move |guild| {
        let Some(guild) = guild else {
            return;
        };
        let roles = role_entries(&guild);
        let applied = if_current(generation, |viewer| {
            for entry in viewer.entries.iter_mut().filter(|entry| !entry.member) {
                if let Some((_, role)) = roles.iter().find(|(_, role)| role.id == entry.id) {
                    entry.label = role.label.clone();
                }
            }
        });
        if applied {
            render();
        }
    });
}

fn name_members(generation: u64, user_ids: Vec<u64>) {
    if user_ids.is_empty() {
        return;
    }
    actions::read(
        move |view| {
            user_ids
                .iter()
                .filter_map(|&id| {
                    let user = view.user(id)?;
                    let name = user.global_name.filter(|name| !name.is_empty());
                    Some((id, name.unwrap_or(user.username)))
                })
                .collect::<Vec<_>>()
        },
        move |names| {
            let Some(names) = names.filter(|names| !names.is_empty()) else {
                return;
            };
            let applied = if_current(generation, |viewer| {
                for (id, name) in names {
                    if let Some(entry) = viewer
                        .entries
                        .iter_mut()
                        .find(|entry| entry.member && entry.id == id)
                    {
                        entry.label = name;
                    }
                }
            });
            if applied {
                render();
            }
        },
    );
}

fn permission_lines(entry: &Entry) -> Vec<Ui> {
    DISCORD_PERMISSIONS
        .iter()
        .filter_map(|flag| {
            let mask = flag.mask();
            let allowed = match entry.granted {
                Some(granted) => granted & mask != 0,
                None if entry.allow & mask != 0 => true,
                None if entry.deny & mask != 0 => false,
                None => return None,
            };
            let mark = if allowed { "[+]" } else { "[-]" };
            Some(Ui::text(format!("{mark} {}", flag.name)))
        })
        .collect()
}

fn render() {
    let (title, body) = with_viewer(|viewer| {
        let title = format!("{} Permissions", viewer.header);
        let Some(selected) = viewer.entries.get(viewer.selected) else {
            return (title, Ui::text("No permissions to display!"));
        };
        let list: Vec<Ui> = viewer
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let label = if index == viewer.selected {
                    format!("> {}", entry.label)
                } else {
                    entry.label.clone()
                };
                Ui::button(label, UiAction::new(SELECT_BASE + index as u32, 0))
            })
            .collect();
        let body = Ui::row(
            24.0,
            vec![Ui::column(4.0, list), Ui::column(4.0, permission_lines(selected))],
        );
        (title, body)
    });
    let Some(index) = crate::plugins::ui_plugin_index(PLUGIN_ID) else {
        return;
    };
    crate::gpui::open_ui_modal(index, title, body);
    #[cfg(not(test))]
    crate::ui_tap::request_refresh();
}
