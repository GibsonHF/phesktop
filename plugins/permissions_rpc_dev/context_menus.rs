//! Native context-menu contributors for `betterRoleContext` and `fullSearchContext`.

use serde_json::json;

use crate::plugins::api::actions::{self, StoreRole, StoreView, ToastKind};
use crate::plugins::api::menus::{self, MenuItemSpec, MenuKind, MenuTarget};

use super::helpers::format_role_color_hex;
use super::permissions_viewer::decode_permissions;
use super::view_raw::{cached_raw_message, format_raw_json};

/// Finds a role by globally unique snowflake across all guilds currently in Discord's `State` store.
pub(super) fn find_role_in_store(view: &StoreView<'_>, role_id: u64) -> Option<(u64, StoreRole)> {
    for gid in view.guild_ids() {
        for role in view.roles(gid) {
            if role.id == role_id {
                return Some((gid, role));
            }
        }
    }
    None
}

/// Formats a clipboard summary and short toast preview for a role's decoded permissions.
pub(super) fn format_role_permissions_summary(role: &StoreRole) -> (String, String) {
    let granted = decode_permissions(role.permissions);
    let name = if role.name.trim().is_empty() {
        format!("Role {}", role.id)
    } else {
        role.name.clone()
    };
    if granted.is_empty() {
        let msg = format!("{name}: no granted permissions");
        return (msg.clone(), msg);
    }
    let names: Vec<&str> = granted.iter().map(|p| p.name).collect();
    let full = format!(
        "{name} ({}) - {} permission(s): {}",
        role.id,
        names.len(),
        names.join(", ")
    );
    let preview = if names.len() <= 4 {
        format!("{name}: {}", names.join(", "))
    } else {
        format!(
            "{name}: {} (+{} more, copied)",
            names[..4].join(", "),
            names.len() - 4
        )
    };
    (full, preview)
}

/// Registers the native Role context-menu contributor for `betterRoleContext`.
pub(super) fn register_better_role_context_menu() {
    menus::register_contributor("betterRoleContext", &[MenuKind::Role], |target| {
        let Some(role_id) = target.role_id else {
            return Vec::new();
        };
        vec![
            MenuItemSpec::new(
                "phencord-brc-copy-id",
                "Copy Role ID",
                Some("Copy"),
                move |_| {
                    actions::copy_text(&role_id.to_string());
                    actions::toast("Copied Role ID", ToastKind::Success);
                },
            ),
            MenuItemSpec::new(
                "phencord-brc-copy-color",
                "Copy Role Color",
                Some("Copy"),
                move |_| {
                    let queued = actions::read(
                        move |view| find_role_in_store(view, role_id),
                        move |found| match found.flatten() {
                            Some((_, role)) => {
                                let raw = if role.color != 0 {
                                    role.color
                                } else {
                                    role.primary_color
                                };
                                match format_role_color_hex(raw) {
                                    Some(hex) => {
                                        actions::copy_text(&hex);
                                        actions::toast(
                                            &format!("Copied {} color: {hex}", role.name),
                                            ToastKind::Success,
                                        );
                                    }
                                    None => {
                                        actions::toast("Role has default color", ToastKind::Plain);
                                    }
                                }
                            }
                            None => {
                                actions::toast("Role not found in store", ToastKind::Error);
                            }
                        },
                    );
                    if !queued {
                        actions::toast("Discord store is unavailable", ToastKind::Error);
                    }
                },
            ),
            MenuItemSpec::new(
                "phencord-brc-view-permissions",
                "View Permissions",
                Some("CircleInformation"),
                move |_| {
                    let queued = actions::read(
                        move |view| find_role_in_store(view, role_id),
                        move |found| match found.flatten() {
                            Some((_, role)) => {
                                let (full, preview) = format_role_permissions_summary(&role);
                                actions::copy_text(&full);
                                actions::toast(&preview, ToastKind::Success);
                            }
                            None => {
                                actions::toast("Role not found in store", ToastKind::Error);
                            }
                        },
                    );
                    if !queued {
                        actions::toast("Discord store is unavailable", ToastKind::Error);
                    }
                },
            ),
        ]
    });
}

/// Formats a canonical Discord message link for a search-result target.
pub(super) fn search_message_link(
    guild_id: Option<u64>,
    channel_id: u64,
    message_id: u64,
) -> String {
    match guild_id {
        Some(gid) => format!("https://discord.com/channels/{gid}/{channel_id}/{message_id}"),
        None => format!("https://discord.com/channels/@me/{channel_id}/{message_id}"),
    }
}

/// Formats the fallback raw JSON for a search result when the full incoming payload is not cached.
pub(super) fn search_result_raw_json(target: &MenuTarget) -> Option<String> {
    let mid = target.message_id?;
    if let Some(cached) = cached_raw_message(&mid.to_string()) {
        return Some(cached);
    }
    let fallback = json!({
        "id": mid.to_string(),
        "channel_id": target.channel_id.map(|v| v.to_string()),
        "guild_id": target.guild_id.map(|v| v.to_string()),
        "author_id": target.user_id.map(|v| v.to_string()),
    });
    Some(format_raw_json(&fallback, true, true))
}

const SNOWFLAKE_MILLISECOND: u64 = 1 << 22;

fn report(done: Option<serde_json::Value>, success: &str, failure: &str) {
    if done.is_some() {
        actions::toast(success, ToastKind::Success);
    } else {
        actions::toast(failure, ToastKind::Error);
    }
}

fn mark_unread(channel_id: u64, message_id: u64) {
    let previous = message_id.saturating_sub(SNOWFLAKE_MILLISECOND);
    actions::rest_json(
        actions::Method::Post,
        &format!("/channels/{channel_id}/messages/{previous}/ack"),
        Some(json!({ "manual": true, "mention_count": 0 })),
        |done| report(done, "Marked as unread", "Could not mark as unread"),
    );
}

fn pin_message(channel_id: u64, message_id: u64) {
    actions::rest_json(
        actions::Method::Put,
        &format!("/channels/{channel_id}/pins/{message_id}"),
        None,
        |done| report(done, "Pinned message", "Could not pin the message"),
    );
}

fn delete_message(channel_id: u64, message_id: u64) {
    actions::confirm("Delete this message?", move |confirmed| {
        if !confirmed {
            return;
        }
        actions::rest_json(
            actions::Method::Delete,
            &format!("/channels/{channel_id}/messages/{message_id}"),
            None,
            |done| report(done, "Deleted message", "Could not delete the message"),
        );
    });
}

/// Registers the native Search Result context-menu contributor for `fullSearchContext`.
pub(super) fn register_full_search_context_menu() {
    menus::register_contributor("fullSearchContext", &[MenuKind::SearchResult], |target| {
        let mut items = Vec::new();
        if let (Some(ch), Some(mid)) = (target.channel_id, target.message_id) {
            let gid = target.guild_id;
            items.push(MenuItemSpec::new(
                "phencord-fsc-copy-link",
                "Copy Message Link",
                Some("Link"),
                move |_| {
                    let link = search_message_link(gid, ch, mid);
                    actions::copy_text(&link);
                    actions::toast("Copied message link", ToastKind::Success);
                },
            ));
            items.push(MenuItemSpec::new(
                "phencord-fsc-jump",
                "Jump to Message",
                Some("ArrowLargeRight"),
                move |_| {
                    if !actions::jump_to_message(ch, mid) {
                        actions::toast("Unable to jump to the message", ToastKind::Error);
                    }
                },
            ));
            items.push(MenuItemSpec::new(
                "phencord-fsc-mark-unread",
                "Mark Unread",
                Some("ChatCheck"),
                move |_| mark_unread(ch, mid),
            ));
            items.push(MenuItemSpec::new(
                "phencord-fsc-pin",
                "Pin Message",
                Some("Pin"),
                move |_| pin_message(ch, mid),
            ));
            items.push(
                MenuItemSpec::new(
                    "phencord-fsc-delete",
                    "Delete Message",
                    Some("Trash"),
                    move |_| delete_message(ch, mid),
                )
                .danger(),
            );
        }

        if let Some(mid) = target.message_id {
            items.push(MenuItemSpec::new(
                "phencord-fsc-copy-msg-id",
                "Copy Message ID",
                Some("Copy"),
                move |_| {
                    actions::copy_text(&mid.to_string());
                    actions::toast("Copied message ID", ToastKind::Success);
                },
            ));
            let snapshot = target.clone();
            items.push(MenuItemSpec::new(
                "phencord-fsc-view-raw",
                "View Raw",
                Some("AngleBrackets"),
                move |_| {
                    if let Some(raw) = search_result_raw_json(&snapshot) {
                        actions::copy_text(&raw);
                        actions::toast("Copied raw message JSON", ToastKind::Success);
                    } else {
                        actions::toast("Raw message JSON unavailable", ToastKind::Error);
                    }
                },
            ));
        }

        if let Some(uid) = target.user_id {
            items.push(MenuItemSpec::new(
                "phencord-fsc-copy-author-id",
                "Copy Author ID",
                Some("User"),
                move |_| {
                    actions::copy_text(&uid.to_string());
                    actions::toast("Copied author ID", ToastKind::Success);
                },
            ));
        }

        items
    });
}
