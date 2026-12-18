use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use base64::Engine;
use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::plugins::api::actions::{self, Method, RestError, StoreView, ToastKind};
use crate::plugins::api::menus::{self, MenuItemSpec, MenuKind};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind, Ui, UiAction,
};

const ACTION_CLONE: u32 = 1;
const ACTION_CLONE_TO: u32 = 2;
const ACTION_EDIT: u32 = 3;
const ACTION_DELETE: u32 = 4;
const ACTION_COPY_LINK: u32 = 5;
const ACTION_OPEN_LINK: u32 = 6;
const ACTION_CLOSE: u32 = 7;

const PERMISSION_ADMINISTRATOR: u64 = 1 << 3;
const PERMISSION_MANAGE_EXPRESSIONS: u64 = 1 << 30;
const PERMISSION_CREATE_EXPRESSIONS: u64 = 1 << 43;
const MEDIA_HOST: &str = "https://media.discordapp.net";
const CDN_HOST: &str = "https://cdn.discordapp.com";
const DEFAULT_EMOJI_NAME: &str = "emoji";
const MAX_EMOJI_BYTES: u64 = 256 * 1024;
const MAX_EMOJI_PROBES: usize = 10;

static EDIT_AND_DELETE: AtomicBool = AtomicBool::new(true);
static STICKER_LINKS: AtomicBool = AtomicBool::new(true);
static PENDING_CLONE: Mutex<Option<(u64, String)>> = Mutex::new(None);

static EXPRESSION_MANAGER_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "editAndDelete",
        label: "Edit And Delete",
        description: "Add \"Edit\" and \"Delete\" options to the expression picker context menu",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "stickerCopyAndOpen",
        label: "Sticker Copy And Open",
        description: "Add \"Copy Sticker Link\" and \"Open Sticker Link\" options to the sticker context menu",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

static EXPRESSION_MANAGER_SPEC: PluginSpec = PluginSpec {
    id: "expressionManager",
    name: "ExpressionManager",
    description: "Clone Emotes & Stickers. Adds context menu options to quickly clone, edit, or delete them. Also adds Copy & Save options for stickers",
    authors: &["GibsonHF"],
    tags: &["Emotes", "Servers"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::UI,
    settings: EXPRESSION_MANAGER_SETTINGS,
};

enum Expression {
    Emoji { guild: u64, name: String },
    Sticker { guild: u64, name: String },
}

pub(super) struct ExpressionManager;

pub(super) fn error_text(error: &RestError) -> String {
    match error {
        RestError::Api { message, .. } => message.clone(),
        RestError::Status(code, _) => format!("HTTP {code}"),
        RestError::RateLimited { .. } => "Rate limited, try again shortly".to_owned(),
        RestError::Transport => "Network error".to_owned(),
    }
}

pub(super) fn sticker_extension(format_type: u64) -> &'static str {
    match format_type {
        3 => "json",
        4 => "gif",
        _ => "png",
    }
}

pub(super) fn sticker_url(id: u64, format_type: u64) -> String {
    format!(
        "{MEDIA_HOST}/stickers/{id}.{}?size=512&lossless=true&animated=true",
        sticker_extension(format_type)
    )
}

fn json_body(response: Result<actions::RestResponse, RestError>) -> Option<Value> {
    serde_json::from_slice(&response.ok()?.body).ok()
}

pub(super) fn with_sticker(id: u64, cb: impl FnOnce(Option<Value>) + Send + 'static) {
    let queued = actions::rest(Method::Get, &format!("/stickers/{id}"), None, move |response| {
        cb(json_body(response))
    });
    if !queued {
        actions::toast("Could not reach Discord right now", ToastKind::Error);
    }
}

fn fail(message: &str) {
    actions::toast(message, ToastKind::Error);
}

fn show_modal(title: &str, body: Ui) {
    let config = PhencordConfig::default();
    PluginContext::new(&EXPRESSION_MANAGER_SPEC, &config).open_modal(title, body);
}

fn permitted_guilds(store: &StoreView<'_>, permission: u64) -> Vec<(u64, String)> {
    let Some(me) = store.current_user().map(|u| u.id) else {
        return Vec::new();
    };
    store
        .guild_ids()
        .into_iter()
        .filter_map(|id| {
            let guild = store.guild(id)?;
            if guild.owner_id != me {
                let member = store.member(id, me)?;
                let granted = store
                    .roles(id)
                    .iter()
                    .filter(|r| r.id == id || member.roles.contains(&r.id))
                    .fold(0, |acc, r| acc | r.permissions);
                if granted & (PERMISSION_ADMINISTRATOR | permission) == 0 {
                    return None;
                }
            }
            Some((id, guild.name))
        })
        .collect()
}

fn typed_name(cb: impl FnOnce(Option<String>) + Send + 'static) {
    let queued = actions::composer_text(move |text| {
        let name: String = text
            .unwrap_or_default()
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(30)
            .collect();
        cb((name.len() >= 2).then_some(name));
    });
    if !queued {
        fail("Could not read the message box right now");
    }
}

fn locate(id: u64, cb: impl FnOnce(Option<Expression>) + Send + 'static) {
    with_sticker(id, move |sticker| {
        if let Some(sticker) = sticker {
            let guild = sticker
                .get("guild_id")
                .and_then(Value::as_str)
                .and_then(|g| g.parse().ok());
            let name = sticker.get("name").and_then(Value::as_str).unwrap_or("sticker");
            cb(guild.map(|guild| Expression::Sticker {
                guild,
                name: name.to_owned(),
            }));
            return;
        }
        let queued = actions::read(
            |store| permitted_guilds(store, PERMISSION_MANAGE_EXPRESSIONS),
            move |guilds| {
                let mut guilds = guilds.unwrap_or_default();
                guilds.truncate(MAX_EMOJI_PROBES);
                probe_emoji(guilds, id, cb)
            },
        );
        if !queued {
            fail_lookup();
        }
    });
}

fn fail_lookup() {
    fail("Could not look up the expression right now");
}

fn probe_emoji(mut guilds: Vec<(u64, String)>, id: u64, cb: impl FnOnce(Option<Expression>) + Send + 'static) {
    let Some((guild, _)) = guilds.pop() else {
        cb(None);
        return;
    };
    let queued = actions::rest(
        Method::Get,
        &format!("/guilds/{guild}/emojis/{id}"),
        None,
        move |response| match json_body(response) {
            Some(emoji) => {
                let name = emoji.get("name").and_then(Value::as_str).unwrap_or(DEFAULT_EMOJI_NAME);
                cb(Some(Expression::Emoji {
                    guild,
                    name: name.to_owned(),
                }));
            }
            None => probe_emoji(guilds, id, cb),
        },
    );
    if !queued {
        fail_lookup();
    }
}

fn fetch_emoji_image(id: u64) -> Result<String, String> {
    let agent = crate::gpui::hardened_http_agent_with_timeout(Duration::from_secs(15));
    for (extension, mime) in [("gif", "image/gif"), ("png", "image/png")] {
        let url = format!("{CDN_HOST}/emojis/{id}.{extension}?size=128");
        let Ok(response) = agent.get(&url).call() else {
            continue;
        };
        let mut bytes = Vec::new();
        if response
            .into_reader()
            .take(MAX_EMOJI_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MAX_EMOJI_BYTES
            || (extension == "gif" && !bytes.starts_with(b"GIF8"))
        {
            continue;
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        return Ok(format!("data:{mime};base64,{encoded}"));
    }
    Err("Could not download the emoji image".to_owned())
}

fn clone_emoji(id: u64, guild: u64, name: String) {
    let spawned = std::thread::Builder::new()
        .name("phencord-emoji-clone".to_owned())
        .spawn(move || {
            let image = match fetch_emoji_image(id) {
                Ok(image) => image,
                Err(message) => return fail(&message),
            };
            let queued = actions::rest(
                Method::Post,
                &format!("/guilds/{guild}/emojis"),
                Some(json!({ "name": name, "image": image })),
                |response| match response {
                    Ok(_) => {
                        actions::toast("Successfully cloned the emoji!", ToastKind::Success);
                    }
                    Err(e) => fail(&format!("Failed to clone: {}", error_text(&e))),
                },
            );
            if !queued {
                fail("Could not reach Discord right now");
            }
        });
    if spawned.is_err() {
        fail("Could not start the clone");
    }
}

fn open_clone_modal(id: u64) {
    with_sticker(id, move |sticker| {
        if sticker.is_some() {
            fail("Cloning stickers needs a file upload, which is not supported yet");
            return;
        }
        typed_name(move |typed| {
            let name = typed.unwrap_or_else(|| DEFAULT_EMOJI_NAME.to_owned());
            let shown = name.clone();
            *PENDING_CLONE.lock().unwrap_or_else(PoisonError::into_inner) = Some((id, name));
            let queued = actions::read(
                |store| permitted_guilds(store, PERMISSION_CREATE_EXPRESSIONS),
                move |guilds| {
                    let mut rows = vec![Ui::text(format!(
                        "Clones the emoji as \"{shown}\". Type another name in the message box and reopen this to change it."
                    ))];
                    for (guild, title) in guilds.unwrap_or_default() {
                        rows.push(Ui::button(title, UiAction::new(ACTION_CLONE_TO, guild)));
                    }
                    rows.push(Ui::button("Close", UiAction::new(ACTION_CLOSE, 0)));
                    show_modal("Clone Emoji", Ui::column(8.0, rows));
                },
            );
            if !queued {
                fail("Could not list your servers right now");
            }
        });
    });
}

fn rename(id: u64) {
    typed_name(move |typed| {
        let Some(name) = typed else {
            fail("Type the new name in the message box first (2 to 30 letters, numbers or underscores)");
            return;
        };
        locate(id, move |found| {
            let (path, old) = match found {
                Some(Expression::Emoji { guild, name }) => (format!("/guilds/{guild}/emojis/{id}"), name),
                Some(Expression::Sticker { guild, name }) => (format!("/guilds/{guild}/stickers/{id}"), name),
                None => return fail("You cannot manage this expression"),
            };
            let target = name.clone();
            actions::confirm(&format!("Rename {old} to {target}?"), move |accepted| {
                if !accepted {
                    return;
                }
                actions::rest(Method::Patch, &path, Some(json!({ "name": name })), |response| {
                    match response {
                        Ok(_) => {
                            actions::toast("Expression renamed", ToastKind::Success);
                        }
                        Err(e) => fail(&format!("Failed to rename: {}", error_text(&e))),
                    }
                });
            });
        });
    });
}

fn delete(id: u64) {
    locate(id, move |found| {
        let (path, name) = match found {
            Some(Expression::Emoji { guild, name }) => (format!("/guilds/{guild}/emojis/{id}"), name),
            Some(Expression::Sticker { guild, name }) => (format!("/guilds/{guild}/stickers/{id}"), name),
            None => return fail("You cannot manage this expression"),
        };
        actions::confirm(&format!("Delete {name}? This cannot be undone."), move |accepted| {
            if !accepted {
                return;
            }
            actions::rest(Method::Delete, &path, None, |response| match response {
                Ok(_) => {
                    actions::toast("Expression deleted successfully.", ToastKind::Success);
                }
                Err(e) => fail(&format!("Failed to delete: {}", error_text(&e))),
            });
        });
    });
}

pub(super) fn sticker_link(id: u64, open: bool) {
    with_sticker(id, move |sticker| {
        let Some(sticker) = sticker else {
            return fail("This is not a sticker");
        };
        let format_type = sticker.get("format_type").and_then(Value::as_u64).unwrap_or(1);
        let url = sticker_url(id, format_type);
        if open {
            actions::open_url(&url);
        } else if actions::copy_text(&url) {
            actions::toast("Link copied!", ToastKind::Success);
        }
    });
}

fn register_menu() {
    menus::register_contributor("expressionManager", &[MenuKind::ExpressionPicker], |target| {
        if target.message_id.is_none() {
            return Vec::new();
        }
        let item = |slug: &str, label: &str, icon, key| {
            MenuItemSpec::action(
                format!("vc-em-{slug}"),
                label,
                Some(icon),
                "expressionManager",
                key,
            )
        };
        let mut items = vec![item("clone", "Clone Emoji", "PlusMedium", ACTION_CLONE)];
        if EDIT_AND_DELETE.load(Ordering::Acquire) {
            items.push(item("edit", "Edit Name", "Pencil", ACTION_EDIT));
            items.push(item("delete", "Delete Expression", "Trash", ACTION_DELETE).danger());
        }
        if STICKER_LINKS.load(Ordering::Acquire) {
            items.push(item("copy-link", "Copy Sticker Link", "Link", ACTION_COPY_LINK));
            items.push(item("open-link", "Open Sticker Link", "LinkExternalSmall", ACTION_OPEN_LINK));
        }
        items
    });
}

fn apply_settings(ctx: &PluginContext<'_>) {
    EDIT_AND_DELETE.store(ctx.bool("editAndDelete"), Ordering::Release);
    STICKER_LINKS.store(ctx.bool("stickerCopyAndOpen"), Ordering::Release);
}

impl NativePlugin for ExpressionManager {
    fn spec(&self) -> &'static PluginSpec {
        &EXPRESSION_MANAGER_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        apply_settings(ctx);
        register_menu();
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        apply_settings(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        menus::unregister_plugin("expressionManager");
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_ui_action(&self, action: UiAction, ctx: &PluginContext<'_>) {
        match action.key {
            ACTION_CLONE => open_clone_modal(action.arg),
            ACTION_CLONE_TO => {
                let pending = PENDING_CLONE
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                ctx.close_modal();
                if let Some((id, name)) = pending {
                    clone_emoji(id, action.arg, name);
                }
            }
            ACTION_EDIT => rename(action.arg),
            ACTION_DELETE => delete(action.arg),
            ACTION_COPY_LINK => sticker_link(action.arg, false),
            ACTION_OPEN_LINK => sticker_link(action.arg, true),
            ACTION_CLOSE => ctx.close_modal(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticker_links_follow_the_format_type() {
        assert_eq!(
            sticker_url(42, 1),
            "https://media.discordapp.net/stickers/42.png?size=512&lossless=true&animated=true"
        );
        assert!(sticker_url(42, 4).contains("42.gif"));
        assert!(sticker_url(42, 3).contains("42.json"));
    }

    #[test]
    fn error_text_prefers_the_api_message() {
        let api = RestError::Api {
            code: 30008,
            message: "Maximum number of emojis reached".to_owned(),
            status: 400,
        };
        assert_eq!(error_text(&api), "Maximum number of emojis reached");
        assert_eq!(error_text(&RestError::Status(403, String::new())), "HTTP 403");
    }
}
