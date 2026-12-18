use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::Value;

use crate::plugins::api::actions::{self, Method};
use crate::plugins::api::{Ui, UiAction};

use super::server_info_format::{avatar_url, display_name, format_utc, icon_url};
use super::show_timeout_duration::parse_iso8601_epoch_secs;

pub(super) const OPEN: u32 = 1;
const TAB_BASE: u32 = 10;
const ICON_SIZE: f32 = 64.0;
const BANNER_SIZE: f32 = 160.0;
const AVATAR_SIZE: f32 = 32.0;
const VERIFICATION_LEVELS: [&str; 5] = ["None", "Low", "Medium", "High", "Highest"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Tab {
    #[default]
    Info,
    Friends,
    Blocked,
    Ignored,
}

const TABS: [Tab; 4] = [Tab::Info, Tab::Friends, Tab::Blocked, Tab::Ignored];

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Self::Info => "Server Info",
            Self::Friends => "Friends",
            Self::Blocked => "Blocked Users",
            Self::Ignored => "Ignored Users",
        }
    }

    fn from_key(key: u32) -> Option<Self> {
        TABS.get(key.checked_sub(TAB_BASE)? as usize).copied()
    }
}

#[derive(Clone, Debug)]
struct Person {
    name: String,
    avatar_url: String,
    tab: Tab,
}

#[derive(Default)]
struct Panel {
    generation: u64,
    guild_id: u64,
    guild: Option<Value>,
    channel_count: Option<usize>,
    joined_at: Option<i64>,
    owner: Option<String>,
    tab: Tab,
    people: Option<Vec<Person>>,
}

static PANEL: LazyLock<Mutex<Panel>> = LazyLock::new(|| Mutex::new(Panel::default()));

fn with_panel<R>(f: impl FnOnce(&mut Panel) -> R) -> R {
    f(&mut PANEL.lock().unwrap_or_else(PoisonError::into_inner))
}

fn if_current(generation: u64, f: impl FnOnce(&mut Panel)) -> bool {
    with_panel(|panel| {
        if panel.generation != generation {
            return false;
        }
        f(panel);
        true
    })
}

pub(super) fn handle_action(action: UiAction) {
    if action.key == OPEN {
        open(action.arg);
    } else if let Some(tab) = Tab::from_key(action.key) {
        select_tab(tab);
    }
}

fn open(guild_id: u64) {
    if guild_id == 0 {
        return;
    }
    let generation = with_panel(|panel| {
        let generation = panel.generation + 1;
        *panel = Panel {
            generation,
            guild_id,
            ..Panel::default()
        };
        generation
    });
    render();

    actions::rest_json(
        Method::Get,
        &format!("/guilds/{guild_id}?with_counts=true"),
        None,
        move |guild| {
            let owner_id = guild
                .as_ref()
                .and_then(|guild| id_of(guild, "owner_id"));
            if !if_current(generation, |panel| panel.guild = guild) {
                return;
            }
            render();
            if let Some(owner_id) = owner_id {
                fetch_owner(generation, owner_id);
            }
        },
    );
    actions::rest_json(
        Method::Get,
        &format!("/guilds/{guild_id}/channels"),
        None,
        move |channels| {
            let count = channels
                .as_ref()
                .and_then(Value::as_array)
                .map(Vec::len);
            if if_current(generation, |panel| panel.channel_count = count) {
                render();
            }
        },
    );
    actions::rest_json(
        Method::Get,
        &format!("/users/@me/guilds/{guild_id}/member"),
        None,
        move |member| {
            let joined = member
                .as_ref()
                .and_then(|member| member.get("joined_at")?.as_str())
                .and_then(parse_iso8601_epoch_secs);
            if if_current(generation, |panel| panel.joined_at = joined) {
                render();
            }
        },
    );
    actions::read(
        move |view| {
            view.relationships()
                .into_iter()
                .filter(|relationship| {
                    matches!(relationship.kind, 1 | 2)
                        && view.member(guild_id, relationship.user_id).is_some()
                })
                .map(|relationship| {
                    let tab = if relationship.kind == 1 {
                        Tab::Friends
                    } else {
                        Tab::Blocked
                    };
                    let id = relationship.user_id;
                    match view.user(id) {
                        Some(user) => Person {
                            name: user
                                .global_name
                                .filter(|name| !name.is_empty())
                                .unwrap_or(user.username),
                            avatar_url: avatar_url(id, user.avatar.as_deref()),
                            tab,
                        },
                        None => Person {
                            name: relationship.nickname.unwrap_or_else(|| "Unknown".to_owned()),
                            avatar_url: avatar_url(id, None),
                            tab,
                        },
                    }
                })
                .collect::<Vec<_>>()
        },
        move |people| {
            let people = people.unwrap_or_default();
            if if_current(generation, |panel| panel.people = Some(people)) {
                render();
            }
        },
    );
}

fn fetch_owner(generation: u64, owner_id: u64) {
    actions::read(
        move |view| {
            view.user(owner_id)
                .map(|user| user.global_name.filter(|name| !name.is_empty()).unwrap_or(user.username))
        },
        move |name| match name.flatten() {
            Some(name) => {
                if if_current(generation, |panel| panel.owner = Some(name)) {
                    render();
                }
            }
            None => fetch_owner_rest(generation, owner_id),
        },
    );
}

fn fetch_owner_rest(generation: u64, owner_id: u64) {
    actions::rest_json(
        Method::Get,
        &format!("/users/{owner_id}"),
        None,
        move |user| {
            let name = user.as_ref().map(display_name);
            if if_current(generation, |panel| panel.owner = name) {
                render();
            }
        },
    );
}

fn select_tab(tab: Tab) {
    with_panel(|panel| panel.tab = tab);
    render();
}

fn id_of(value: &Value, key: &str) -> Option<u64> {
    value.get(key)?.as_str()?.parse().ok()
}

fn field(name: &str, value: String) -> Ui {
    Ui::column(
        4.0,
        vec![Ui::text(name).size(12.0).weight(600.0), Ui::text(value)],
    )
}

fn info_fields(panel: &Panel) -> Vec<Ui> {
    let Some(guild) = &panel.guild else {
        return vec![Ui::text("Loading...")];
    };
    let text = |key: &str| {
        guild
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let count = |key: &str| guild.get(key).and_then(Value::as_u64).unwrap_or(0);
    let dash = || "-".to_owned();
    let verification = guild
        .get("verification_level")
        .and_then(Value::as_u64)
        .and_then(|level| VERIFICATION_LEVELS.get(level as usize))
        .copied()
        .unwrap_or("?");
    let roles = guild
        .get("roles")
        .and_then(Value::as_array)
        .map_or_else(dash, |roles| roles.len().saturating_sub(1).to_string());
    vec![
        field(
            "Server Owner",
            panel.owner.clone().unwrap_or_else(|| "Loading...".to_owned()),
        ),
        field(
            "Created At",
            format_utc(((panel.guild_id >> 22) / 1_000 + 1_420_070_400) as i64),
        ),
        field(
            "Joined At",
            panel.joined_at.map_or_else(dash, format_utc),
        ),
        field(
            "Vanity Link",
            text("vanity_url_code").map_or_else(dash, |code| format!("discord.gg/{code}")),
        ),
        field(
            "Preferred Locale",
            text("preferred_locale").unwrap_or_else(dash),
        ),
        field("Verification Level", verification.to_owned()),
        field(
            "Server Boosts",
            format!(
                "{} (Level {})",
                count("premium_subscription_count"),
                count("premium_tier")
            ),
        ),
        field(
            "Channels",
            panel
                .channel_count
                .map_or_else(|| "?".to_owned(), |count| count.to_string()),
        ),
        field("Roles", roles),
    ]
}

fn tab_people(panel: &Panel, tab: Tab) -> impl Iterator<Item = &Person> {
    panel
        .people
        .iter()
        .flatten()
        .filter(move |person| person.tab == tab)
}

fn person_rows(panel: &Panel, tab: Tab) -> Vec<Ui> {
    if tab == Tab::Ignored {
        return vec![Ui::text("Discord does not expose ignored users to this plugin.")];
    }
    if panel.people.is_none() {
        return vec![Ui::text("Loading...")];
    }
    let rows: Vec<Ui> = tab_people(panel, tab)
        .map(|person| {
            Ui::row(
                8.0,
                vec![
                    Ui::avatar(person.avatar_url.clone(), AVATAR_SIZE),
                    Ui::text(person.name.clone()),
                ],
            )
        })
        .collect();
    if rows.is_empty() {
        return vec![Ui::text("Nobody here.")];
    }
    rows
}

fn tab_label(panel: &Panel, tab: Tab) -> String {
    let mut label = tab.label().to_owned();
    if matches!(tab, Tab::Friends | Tab::Blocked) && panel.people.is_some() {
        label.push_str(&format!(" ({})", tab_people(panel, tab).count()));
    }
    if panel.tab == tab {
        label = format!("> {label}");
    }
    label
}

fn render() {
    let (title, body) = with_panel(|panel| {
        let guild = panel.guild.as_ref();
        let name = guild
            .and_then(|guild| guild.get("name")?.as_str())
            .unwrap_or("Server Info")
            .to_owned();
        let description = guild
            .and_then(|guild| guild.get("description")?.as_str())
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        let icon = guild.and_then(|guild| icon_url(guild, panel.guild_id, "icon", 128));
        let banner = guild.and_then(|guild| icon_url(guild, panel.guild_id, "banner", 512));

        let mut header = Vec::new();
        if let Some(icon) = icon {
            header.push(Ui::image(icon, ICON_SIZE));
        }
        let mut heading = vec![Ui::text(name.clone()).size(20.0).weight(700.0)];
        heading.extend(description.map(Ui::text));
        header.push(Ui::column(4.0, heading));

        let tabs = TABS
            .iter()
            .map(|&tab| {
                Ui::button(
                    tab_label(panel, tab),
                    UiAction::new(TAB_BASE + TABS.iter().position(|&t| t == tab).unwrap_or(0) as u32, 0),
                )
            })
            .collect();

        let mut content = Vec::new();
        if panel.tab == Tab::Info {
            if let Some(banner) = banner {
                content.push(Ui::image(banner, BANNER_SIZE));
            }
            content.extend(info_fields(panel));
        } else {
            content.extend(person_rows(panel, panel.tab));
        }

        let body = Ui::column(
            12.0,
            vec![
                Ui::row(12.0, header),
                Ui::row(8.0, tabs),
                Ui::column(12.0, content),
            ],
        );
        (name, body)
    });
    show(title, body);
}

fn show(title: String, body: Ui) {
    let Some(index) = crate::plugins::ui_plugin_index("serverInfo") else {
        return;
    };
    crate::gpui::open_ui_modal(index, title, body);
    #[cfg(not(test))]
    crate::ui_tap::request_refresh();
}
