//! Native context-menu contributor for `viewRaw` (Message, Guild, Channel, and User menus).

use serde_json::json;

use crate::plugins::api::actions::{self, StoreChannel, StoreGuild, StoreUser, ToastKind};
use crate::plugins::api::menus::{self, MenuItemSpec, MenuKind};
use crate::plugins::api::PluginContext;

use super::view_raw::{cached_raw_message_with_options, format_raw_json};

fn guild_to_raw_json(g: &StoreGuild, sort_keys: bool, strip_sensitive: bool) -> String {
    let v = json!({
        "id": g.id.to_string(),
        "name": g.name,
        "owner_id": g.owner_id.to_string(),
        "icon": g.icon,
        "banner": g.banner,
        "preferred_locale": g.preferred_locale,
        "premium_tier": g.premium_tier,
        "member_count": g.member_count,
        "joined_at_ms": g.joined_at_ms,
        "channel_ids": g.channel_ids.iter().map(u64::to_string).collect::<Vec<_>>(),
    });
    format_raw_json(&v, sort_keys, strip_sensitive)
}

fn channel_to_raw_json(c: &StoreChannel, sort_keys: bool, strip_sensitive: bool) -> String {
    let v = json!({
        "id": c.id.to_string(),
        "guild_id": c.guild_id.map(|id| id.to_string()),
        "parent_id": c.parent_id.map(|id| id.to_string()),
        "last_message_id": c.last_message_id.map(|id| id.to_string()),
        "owner_id": c.owner_id.map(|id| id.to_string()),
        "name": c.name,
        "recipients": c.recipients.iter().map(u64::to_string).collect::<Vec<_>>(),
        "position": c.position,
        "type": c.kind,
        "nsfw": c.nsfw,
    });
    format_raw_json(&v, sort_keys, strip_sensitive)
}

fn user_to_raw_json(u: &StoreUser, sort_keys: bool, strip_sensitive: bool) -> String {
    let v = json!({
        "id": u.id.to_string(),
        "username": u.username,
        "global_name": u.global_name,
        "avatar": u.avatar,
        "bot": u.bot,
        "discriminator": u.discriminator,
        "public_flags": u.public_flags,
    });
    format_raw_json(&v, sort_keys, strip_sensitive)
}

/// Synchronizes `viewRaw`'s native context-menu contributor with current plugin settings.
pub(super) fn sync_view_raw_menus(ctx: &PluginContext<'_>) {
    let show_msg = ctx.bool("showRawMessage");
    let show_msg_menu = show_msg && ctx.bool("messageContextMenu");
    let show_guild = ctx.bool("showRawGuild");
    let show_channel = show_msg || show_guild;
    let show_user = ctx.bool("showRawUser");
    let sort_keys = ctx.bool("sortKeys");
    let strip_sensitive = ctx.bool("stripSensitiveData");

    let mut kinds = Vec::new();
    if show_msg_menu {
        kinds.push(MenuKind::Message);
    }
    if show_guild {
        kinds.push(MenuKind::Guild);
    }
    if show_channel {
        kinds.push(MenuKind::Channel);
    }
    if show_user {
        kinds.push(MenuKind::User);
    }

    if kinds.is_empty() {
        menus::unregister_plugin("viewRaw");
        return;
    }

    menus::register_contributor("viewRaw", &kinds, move |target| match target.kind {
        MenuKind::Message if show_msg_menu => {
            let Some(mid) = target.message_id else {
                return Vec::new();
            };
            vec![MenuItemSpec::new(
                "phencord-view-raw-message",
                "View Raw",
                Some("AngleBrackets"),
                move |_| {
                    let id = mid.to_string();
                    match cached_raw_message_with_options(&id, sort_keys, strip_sensitive) {
                        Some(json) => {
                            actions::copy_text(&json);
                            actions::toast("Copied to clipboard!", ToastKind::Success);
                        }
                        None => {
                            actions::toast("Raw message JSON not cached yet", ToastKind::Error);
                        }
                    }
                },
            )]
        }
        MenuKind::Guild if show_guild => {
            let Some(gid) = target.guild_id else {
                return Vec::new();
            };
            vec![MenuItemSpec::new(
                "phencord-view-raw-guild",
                "View Raw",
                Some("AngleBrackets"),
                move |_| {
                    let queued = actions::read(
                        move |view| view.guild(gid),
                        move |res| match res.flatten() {
                            Some(guild) => {
                                let json = guild_to_raw_json(&guild, sort_keys, strip_sensitive);
                                actions::copy_text(&json);
                                actions::toast("Copied raw guild JSON!", ToastKind::Success);
                            }
                            None => {
                                actions::toast("Guild not found in store", ToastKind::Error);
                            }
                        },
                    );
                    if !queued {
                        actions::toast("Discord store is unavailable", ToastKind::Error);
                    }
                },
            )]
        }
        MenuKind::Channel if show_channel => {
            let Some(cid) = target.channel_id else {
                return Vec::new();
            };
            vec![MenuItemSpec::new(
                "phencord-view-raw-channel",
                "View Raw",
                Some("AngleBrackets"),
                move |_| {
                    let queued = actions::read(
                        move |view| view.channel(cid),
                        move |res| match res.flatten() {
                            Some(channel) => {
                                let json =
                                    channel_to_raw_json(&channel, sort_keys, strip_sensitive);
                                actions::copy_text(&json);
                                actions::toast("Copied raw channel JSON!", ToastKind::Success);
                            }
                            None => {
                                actions::toast("Channel not found in store", ToastKind::Error);
                            }
                        },
                    );
                    if !queued {
                        actions::toast("Discord store is unavailable", ToastKind::Error);
                    }
                },
            )]
        }
        MenuKind::User if show_user => {
            let Some(uid) = target.user_id else {
                return Vec::new();
            };
            vec![MenuItemSpec::new(
                "phencord-view-raw-user",
                "View Raw",
                Some("AngleBrackets"),
                move |_| {
                    let queued = actions::read(
                        move |view| view.user(uid),
                        move |res| match res.flatten() {
                            Some(user) => {
                                let json = user_to_raw_json(&user, sort_keys, strip_sensitive);
                                actions::copy_text(&json);
                                actions::toast("Copied raw user JSON!", ToastKind::Success);
                            }
                            None => {
                                actions::toast("User not found in store", ToastKind::Error);
                            }
                        },
                    );
                    if !queued {
                        actions::toast("Discord store is unavailable", ToastKind::Error);
                    }
                },
            )]
        }
        _ => Vec::new(),
    });
}
