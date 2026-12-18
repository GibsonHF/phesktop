//! Gateway-backed guild role and member display-name colour cache for `TypingTweaks`.

use std::collections::HashMap;
use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::Value;

use crate::plugins::api::parse_hex_color;

use super::typing_display::TypingUserInfo;
use super::typing_state::{bound_insert, parse_u64_id};

const MAX_MEMBER_CACHE: usize = 2048;

#[derive(Default)]
struct RoleColorCache {
    /// `user_id -> (username, global_name)`
    user_names: HashMap<u64, (String, Option<String>)>,
    /// `guild_id -> role_id -> (position, rgb_color)`
    guild_roles: HashMap<u64, HashMap<u64, (i64, u32)>>,
    /// `(guild_id, user_id) -> (nick, role_ids)`
    member_roles: HashMap<(u64, u64), (Option<String>, Vec<u64>)>,
    /// `(guild_id, display_name) -> highest non-zero role rgb`
    name_colors: HashMap<(u64, String), u32>,
}

static ROLE_COLORS: LazyLock<RwLock<RoleColorCache>> =
    LazyLock::new(|| RwLock::new(RoleColorCache::default()));

/// Looks up the highest-position non-zero role colour (`0x00RRGGBB`) for a display name shown in
/// `typing-row` inside `guild_id`.
pub(super) fn role_color_for_typing_name(guild_id: u64, display_name: &str) -> Option<u32> {
    let trimmed = display_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    ROLE_COLORS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .name_colors
        .get(&(guild_id, trimmed.to_owned()))
        .copied()
}

/// Role colour of `display_name`: the typers of the channel first, then the guild's name cache.
pub(super) fn typing_name_color(
    typers: &[TypingUserInfo],
    guild_id: u64,
    display_name: &str,
) -> Option<u32> {
    let name = display_name.trim();
    typers
        .iter()
        .find(|typer| typer.display_name == name)
        .and_then(|typer| parse_hex_color(typer.role_color.as_deref()?))
        .map(|c| u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b))
        .or_else(|| role_color_for_typing_name(guild_id, name))
}

/// Ingests Gateway events for `TypingTweaks` role-colour resolution.
pub(super) fn ingest_tweaks_gateway(event: &str, data: &Value) {
    let mut cache = ROLE_COLORS.write().unwrap_or_else(PoisonError::into_inner);
    match event {
        "READY" => {
            if let Some(user) = data.get("user") {
                ingest_user_obj(&mut cache, user);
            }
            if let Some(users) = data.get("users").and_then(Value::as_array) {
                for u in users {
                    ingest_user_obj(&mut cache, u);
                }
            }
            if let Some(guilds) = data.get("guilds").and_then(Value::as_array) {
                let merged = data.get("merged_members").and_then(Value::as_array);
                for (idx, g) in guilds.iter().enumerate() {
                    ingest_guild_roles_and_members(&mut cache, g);
                    if let (Some(gid), Some(list)) = (
                        g.get("id").and_then(parse_u64_id),
                        merged.and_then(|m| m.get(idx)).and_then(Value::as_array),
                    ) {
                        for m in list {
                            ingest_member(&mut cache, gid, None, m);
                        }
                    }
                }
            }
        }
        "GUILD_CREATE" => ingest_guild_roles_and_members(&mut cache, data),
        "GUILD_ROLE_CREATE" | "GUILD_ROLE_UPDATE" => {
            if let (Some(gid), Some(role)) = (
                data.get("guild_id").and_then(parse_u64_id),
                data.get("role"),
            ) {
                ingest_single_role(&mut cache, gid, role);
                recompute_guild_name_colors(&mut cache, gid);
            }
        }
        "GUILD_ROLE_DELETE" => {
            if let (Some(gid), Some(rid)) = (
                data.get("guild_id").and_then(parse_u64_id),
                data.get("role_id").and_then(parse_u64_id),
            ) {
                if let Some(roles) = cache.guild_roles.get_mut(&gid) {
                    roles.remove(&rid);
                }
                recompute_guild_name_colors(&mut cache, gid);
            }
        }
        "GUILD_MEMBER_UPDATE" => {
            if let Some(gid) = data.get("guild_id").and_then(parse_u64_id) {
                ingest_member(&mut cache, gid, None, data);
            }
        }
        "TYPING_START" => {
            let Some(gid) = data.get("guild_id").and_then(parse_u64_id) else {
                return;
            };
            let uid = data.get("user_id").and_then(parse_u64_id);
            if let Some(member) = data.get("member") {
                ingest_member(&mut cache, gid, uid, member);
            }
        }
        _ => {}
    }
}

fn ingest_user_obj(cache: &mut RoleColorCache, user: &Value) {
    let Some(uid) = user.get("id").and_then(parse_u64_id) else {
        return;
    };
    let Some(username) = user.get("username").and_then(Value::as_str) else {
        return;
    };
    let global_name = user
        .get("global_name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    bound_insert(
        &mut cache.user_names,
        uid,
        (username.to_owned(), global_name),
        MAX_MEMBER_CACHE,
    );
}

fn ingest_guild_roles_and_members(cache: &mut RoleColorCache, guild: &Value) {
    let Some(gid) = guild.get("id").and_then(parse_u64_id) else {
        return;
    };
    if let Some(roles) = guild.get("roles").and_then(Value::as_array) {
        for r in roles {
            ingest_single_role(cache, gid, r);
        }
    }
    if let Some(members) = guild.get("members").and_then(Value::as_array) {
        for m in members {
            ingest_member(cache, gid, None, m);
        }
    }
}

fn ingest_single_role(cache: &mut RoleColorCache, gid: u64, role: &Value) {
    let Some(rid) = role.get("id").and_then(parse_u64_id) else {
        return;
    };
    let pos = role.get("position").and_then(Value::as_i64).unwrap_or(0);
    let color = role.get("color").and_then(Value::as_u64).unwrap_or(0) as u32 & 0x00ff_ffff;
    let entry = cache.guild_roles.entry(gid).or_default();
    if color == 0 {
        entry.remove(&rid);
    } else {
        entry.insert(rid, (pos, color));
    }
}

fn ingest_member(cache: &mut RoleColorCache, gid: u64, fallback_uid: Option<u64>, member: &Value) {
    if let Some(u) = member.get("user") {
        ingest_user_obj(cache, u);
    }
    let uid = member
        .get("user")
        .and_then(|u| u.get("id"))
        .and_then(parse_u64_id)
        .or_else(|| member.get("user_id").and_then(parse_u64_id))
        .or(fallback_uid);
    let nick = member
        .get("nick")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    let role_ids: Vec<u64> = member
        .get("roles")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_u64_id).collect())
        .unwrap_or_default();
    let Some(uid) = uid else {
        return;
    };
    let prev_nick = cache
        .member_roles
        .get(&(gid, uid))
        .and_then(|(old_nick, _)| old_nick.clone());
    if let Some(old) = prev_nick.filter(|old| Some(old.as_str()) != nick.as_deref()) {
        let same_as_user = cache
            .user_names
            .get(&uid)
            .is_some_and(|(u, gn)| u == &old || gn.as_deref() == Some(old.as_str()));
        if !same_as_user {
            cache.name_colors.remove(&(gid, old));
        }
    }
    bound_insert(
        &mut cache.member_roles,
        (gid, uid),
        (nick.clone(), role_ids.clone()),
        MAX_MEMBER_CACHE,
    );
    apply_member_name_color(cache, gid, uid, nick.as_deref(), &role_ids);
}

fn highest_role_color(cache: &RoleColorCache, gid: u64, role_ids: &[u64]) -> Option<u32> {
    let roles = cache.guild_roles.get(&gid)?;
    role_ids
        .iter()
        .filter_map(|rid| roles.get(rid).copied())
        .filter(|&(_, rgb)| rgb != 0)
        .max_by_key(|&(pos, _)| pos)
        .map(|(_, rgb)| rgb)
}

fn apply_member_name_color(
    cache: &mut RoleColorCache,
    gid: u64,
    uid: u64,
    nick: Option<&str>,
    role_ids: &[u64],
) {
    let color = highest_role_color(cache, gid, role_ids);
    let mut names: Vec<String> = Vec::with_capacity(3);
    if let Some(n) = nick {
        names.push(n.to_owned());
    }
    if let Some((username, global_name)) = cache.user_names.get(&uid) {
        if let Some(gn) = global_name {
            names.push(gn.clone());
        }
        names.push(username.clone());
    }
    for name in names {
        match color {
            Some(rgb) => bound_insert(&mut cache.name_colors, (gid, name), rgb, MAX_MEMBER_CACHE),
            None => {
                cache.name_colors.remove(&(gid, name));
            }
        }
    }
}

fn recompute_guild_name_colors(cache: &mut RoleColorCache, gid: u64) {
    let members: Vec<(u64, Option<String>, Vec<u64>)> = cache
        .member_roles
        .iter()
        .filter(|&(&(g, _), _)| g == gid)
        .map(|(&(_, uid), (nick, roles))| (uid, nick.clone(), roles.clone()))
        .collect();
    for (uid, nick, roles) in members {
        apply_member_name_color(cache, gid, uid, nick.as_deref(), &roles);
    }
}

pub(super) fn clear_tweaks_state() {
    let mut cache = ROLE_COLORS.write().unwrap_or_else(PoisonError::into_inner);
    cache.name_colors.clear();
    cache.member_roles.clear();
}

#[cfg(test)]
pub(super) fn reset_roles_for_tests() {
    *ROLE_COLORS.write().unwrap_or_else(PoisonError::into_inner) = RoleColorCache::default();
}
