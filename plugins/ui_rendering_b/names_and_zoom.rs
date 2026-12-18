//! `ShowMeYourName` native plugin.

use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::Value;

use super::helpers::{
    BoundedStringMap, MAX_CACHE_ENTRIES, MAX_FRIEND_NICK_CHARS, MAX_ID_LEN, non_empty_str,
    setting_select_value, truncate_chars,
};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
};

// ===========================================================================
// 12. ShowMeYourName (`showMeYourName`)
// ===========================================================================

const SMYN_MODE_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Username then nickname",
        value: "user-nick",
    },
    SelectChoice {
        label: "Nickname then username",
        value: "nick-user",
    },
    SelectChoice {
        label: "Username only",
        value: "user",
    },
    SelectChoice {
        label: "Nickname only",
        value: "nick",
    },
];

const SMYN_FRIEND_NICKNAMES_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Show friend nicknames only in direct messages",
        value: "dms",
    },
    SelectChoice {
        label: "Prefer friend nicknames over server nicknames",
        value: "always",
    },
    SelectChoice {
        label: "Prefer server nicknames over friend nicknames",
        value: "fallback",
    },
];

const SHOW_ME_YOUR_NAME_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "mode",
        label: "Mode",
        description: "How to display usernames and nicks",
        kind: SettingKind::Select {
            default: "user-nick",
            options: SMYN_MODE_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "friendNicknames",
        label: "Friend Nicknames",
        description: "How to prioritise friend nicknames over server nicknames",
        kind: SettingKind::Select {
            default: "dms",
            options: SMYN_FRIEND_NICKNAMES_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "displayNames",
        label: "Display Names",
        description: "Use display names in place of usernames",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "inReplies",
        label: "In Replies",
        description: "Also apply functionality to reply previews",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
];

pub(super) static FRIEND_NICKNAMES_CACHE: LazyLock<RwLock<BoundedStringMap>> =
    LazyLock::new(|| RwLock::new(BoundedStringMap::default()));

/// Registers or removes a trusted local friend nickname for `user_id` used by `ShowMeYourName`.
#[allow(dead_code)]
pub fn set_friend_nickname(user_id: &str, nickname: Option<&str>) {
    if user_id.is_empty() || user_id.len() > MAX_ID_LEN {
        return;
    }
    let mut cache = FRIEND_NICKNAMES_CACHE
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    match nickname.map(str::trim).filter(|s| !s.is_empty()) {
        Some(n) => {
            cache.insert(
                user_id.to_owned(),
                truncate_chars(n, MAX_FRIEND_NICK_CHARS),
                MAX_CACHE_ENTRIES,
            );
        }
        None => {
            cache.remove(user_id);
        }
    }
}

/// Author identity fields supplied to `format_smyn_name`.
pub struct SmynAuthor<'a> {
    pub username: &'a str,
    pub global_name: Option<&'a str>,
    pub server_nick: Option<&'a str>,
    pub friend_nick: Option<&'a str>,
}

/// Display options supplied to `format_smyn_name`.
pub struct SmynOptions<'a> {
    pub is_dm: bool,
    pub mode: &'a str,
    pub friend_nicknames_mode: &'a str,
    pub display_names: bool,
}

/// Formats an author display name according to `ShowMeYourName`'s settings.
pub fn format_smyn_name(author: &SmynAuthor<'_>, opts: &SmynOptions<'_>) -> String {
    let base_name = if opts.display_names {
        author
            .global_name
            .filter(|s| !s.is_empty())
            .unwrap_or(author.username)
    } else {
        author.username
    };

    let clean_server = author.server_nick.filter(|s| !s.is_empty());
    let clean_friend = author.friend_nick.filter(|s| !s.is_empty());
    let clean_global = author.global_name.filter(|s| !s.is_empty());

    let effective_nick = if opts.is_dm {
        clean_friend.or(clean_global)
    } else {
        match opts.friend_nicknames_mode {
            "always" => clean_friend.or(clean_server).or(clean_global),
            "fallback" => clean_server.or(clean_friend).or(clean_global),
            _ => clean_server.or(clean_global),
        }
    };

    match opts.mode {
        "user" => base_name.to_owned(),
        "nick" => effective_nick.unwrap_or(base_name).to_owned(),
        "nick-user" => match effective_nick {
            Some(nick) if nick != base_name => format!("{nick} ({base_name})"),
            _ => base_name.to_owned(),
        },
        // Default: `"user-nick"`
        _ => match effective_nick {
            Some(nick) if nick != base_name => format!("{base_name} ({nick})"),
            _ => base_name.to_owned(),
        },
    }
}

fn apply_smyn_to_message(
    msg: &mut Value,
    inherited_is_dm: bool,
    mode: &str,
    friend_nicknames_mode: &str,
    display_names: bool,
) -> bool {
    let is_dm = match msg.get("guild_id") {
        Some(v) => v.is_null(),
        None => inherited_is_dm,
    };

    let Some(username) = msg
        .get("author")
        .and_then(|a| non_empty_str(a, "username"))
        .map(|s| truncate_chars(s, MAX_FRIEND_NICK_CHARS))
    else {
        return false;
    };

    let author_id = msg
        .get("author")
        .and_then(|a| non_empty_str(a, "id"))
        .map(str::to_owned);
    let global_name = msg
        .get("author")
        .and_then(|a| non_empty_str(a, "global_name"))
        .map(|s| truncate_chars(s, MAX_FRIEND_NICK_CHARS));
    let server_nick = msg
        .get("member")
        .and_then(|m| non_empty_str(m, "nick"))
        .map(|s| truncate_chars(s, MAX_FRIEND_NICK_CHARS));
    // Never let untrusted incoming `friend_nick` poison the global `FRIEND_NICKNAMES_CACHE`.
    // Prefer the trusted local cache, falling back to an inline field for this message only.
    let cached_friend_nick = author_id.as_deref().and_then(|uid| {
        FRIEND_NICKNAMES_CACHE
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(uid)
            .cloned()
    });
    let friend_nick = cached_friend_nick.or_else(|| {
        msg.get("author")
            .and_then(|a| non_empty_str(a, "friend_nick"))
            .or_else(|| non_empty_str(msg, "friend_nick"))
            .map(|s| truncate_chars(s, MAX_FRIEND_NICK_CHARS))
    });

    let formatted = format_smyn_name(
        &SmynAuthor {
            username: &username,
            global_name: global_name.as_deref(),
            server_nick: server_nick.as_deref(),
            friend_nick: friend_nick.as_deref(),
        },
        &SmynOptions {
            is_dm,
            mode,
            friend_nicknames_mode,
            display_names,
        },
    );

    let mut modified = false;
    if let Some(member) = msg.get_mut("member").and_then(Value::as_object_mut) {
        if member.get("nick").and_then(Value::as_str) != Some(formatted.as_str()) {
            member.insert("nick".to_owned(), Value::String(formatted.clone()));
            modified = true;
        }
    }
    if let Some(author) = msg.get_mut("author").and_then(Value::as_object_mut) {
        if author.get("global_name").and_then(Value::as_str) != Some(formatted.as_str()) {
            author.insert("global_name".to_owned(), Value::String(formatted));
            modified = true;
        }
    }
    modified
}

pub struct ShowMeYourNamePlugin;

pub const SHOW_ME_YOUR_NAME_SPEC: PluginSpec = PluginSpec {
    id: "showMeYourName",
    name: "ShowMeYourName",
    description: "Display usernames next to nicks, or no nicks at all",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::INCOMING_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0),
    settings: SHOW_ME_YOUR_NAME_SETTINGS,
};

impl NativePlugin for ShowMeYourNamePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SHOW_ME_YOUR_NAME_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        FRIEND_NICKNAMES_CACHE
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let mode = match setting_select_value(ctx, "mode").as_str() {
            "nick-user" => "nick-user",
            "user" => "user",
            "nick" => "nick",
            _ => "user-nick",
        };
        let in_replies = u8::from(ctx.bool("inReplies"));
        Some(format!(
            ":root {{ --phencord-smyn-mode: \"{mode}\"; --phencord-smyn-in-replies: {in_replies}; }}\n\
             .vc-smyn-suffix {{ color: var(--text-muted); margin-left: 0.25rem; font-weight: 400; }}\n"
        ))
    }

    fn on_incoming_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        let mode = setting_select_value(ctx, "mode");
        let friend_nicknames = setting_select_value(ctx, "friendNicknames");
        let display_names = ctx.bool("displayNames");
        let in_replies = ctx.bool("inReplies");

        let is_dm = msg.get("guild_id").is_none_or(Value::is_null);
        let mut modified =
            apply_smyn_to_message(msg, is_dm, &mode, &friend_nicknames, display_names);

        if in_replies {
            if let Some(ref_msg) = msg.get_mut("referenced_message") {
                if ref_msg.is_object()
                    && apply_smyn_to_message(ref_msg, is_dm, &mode, &friend_nicknames, display_names)
                {
                    modified = true;
                }
            }
        }
        modified
    }
}
