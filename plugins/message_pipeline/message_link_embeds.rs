//! MessageLinkEmbeds plugin implementation and settings specification.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use serde_json::{json, Value};

use crate::plugins::api::{
    parse_id_list, snowflake_timestamp_ms, HookCaps, NativePlugin, PluginContext, PluginSpec,
    SelectChoice, SettingDef, SettingKind,
};

use super::helpers::{
    format_iso8601_from_ms, json_str_id, msg_author_id, msg_author_name, truncate_utf8_bytes,
};
use super::link_embeds_cache::{
    extract_discord_message_links, parse_discord_message_url, CachedLinkTarget, LinkEmbedCache,
};

const LINK_EMBED_MAX_CONTENT_BYTES: usize = 512;
const LINK_EMBED_MAX_EMBEDS_PER_MSG: usize = 4;

// ===========================================================================
// 4. MessageLinkEmbeds
// ===========================================================================

static LIST_MODE_CHOICES: &[SelectChoice] = &[
    SelectChoice {
        label: "Blacklist",
        value: "blacklist",
    },
    SelectChoice {
        label: "Whitelist",
        value: "whitelist",
    },
];

static MESSAGE_LINK_EMBEDS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "messageBackgroundColor",
        label: "Message Background Color",
        description: "Gray side stripe on the preview card instead of blurple (the card background cannot be changed)",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "listMode",
        label: "List Mode",
        description: "Whether to use ID list as blacklist or whitelist",
        kind: SettingKind::Select {
            default: "blacklist",
            options: LIST_MODE_CHOICES,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "idList",
        label: "ID List",
        description: "Guild/channel/user IDs to blacklist or whitelist (separate with comma)",
        kind: SettingKind::String {
            default: "",
            placeholder: "guild_id, channel_id, user_id",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "clearMessageCache",
        label: "Clear Message Cache",
        description: "",
        kind: SettingKind::String {
            default: "",
            placeholder: "Set any text to clear cached message previews",
        },
        requires_restart: false,
    },
];

static MESSAGE_LINK_EMBEDS_SPEC: PluginSpec = PluginSpec {
    id: "messageLinkEmbeds",
    name: "MessageLinkEmbeds",
    description: "Adds a preview to messages that link another message",
    authors: &["GibsonHF"],
    tags: &["Chat", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[
        "_api/messageAccessories",
        "_api/messageUpdater",
        "_api/userSettings",
    ],
    capabilities: HookCaps(
        HookCaps::INCOMING_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0 | HookCaps::LOCAL_STORE.0,
    ),
    settings: MESSAGE_LINK_EMBEDS_SETTINGS,
};

pub(super) struct MessageLinkEmbedsPlugin {
    cache: Mutex<LinkEmbedCache>,
}

impl MessageLinkEmbedsPlugin {
    pub(super) fn new() -> Self {
        Self {
            cache: Mutex::new(LinkEmbedCache::default()),
        }
    }
}

impl NativePlugin for MessageLinkEmbedsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MESSAGE_LINK_EMBEDS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.last_clear_token = ctx.str("clearMessageCache").trim().to_owned();
        }
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.clear();
            cache.last_clear_token.clear();
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.clear_if_token_changed(ctx.str("clearMessageCache"));
        }
        self.sync_theme(ctx);
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let use_msg_bg = ctx.bool("messageBackgroundColor");
        let automod = match ctx.str("automodEmbeds") {
            "always" => "always",
            "prefer" => "prefer",
            _ => "never",
        };
        let bg = if use_msg_bg {
            "var(--background-primary, #313338)"
        } else {
            "var(--background-secondary, #2b2d31)"
        };
        Some(format!(
            ":root {{\n\
               --phencord-mle-bg: {bg};\n\
               --phencord-mle-mode: \"{automod}\";\n\
             }}\n\
             [class*=\"embedFull\"][data-phencord-mle=\"true\"] {{ background: {bg} !important; }}"
        ))
    }

    fn on_incoming_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.clear_if_token_changed(ctx.str("clearMessageCache"));
        }

        // Index current message so future links to it render full rich previews (bounded RAM).
        if let (Some(id), Some(ch_id)) = (
            msg.get("id").and_then(json_str_id),
            msg.get("channel_id").and_then(json_str_id),
        ) {
            let target = CachedLinkTarget {
                guild_id: msg.get("guild_id").and_then(json_str_id),
                author_id: msg_author_id(msg),
                author_name: truncate_utf8_bytes(&msg_author_name(msg), 64),
                content: truncate_utf8_bytes(
                    msg.get("content").and_then(Value::as_str).unwrap_or(""),
                    LINK_EMBED_MAX_CONTENT_BYTES,
                ),
                timestamp: msg
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .map(|s| truncate_utf8_bytes(s, 64)),
            };
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.insert(ch_id, id, target);
        }

        let content = msg
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if !content.contains("/channels/") {
            return false;
        }
        let links = extract_discord_message_links(&content);
        if links.is_empty() {
            return false;
        }

        let list_mode = ctx.str("listMode");
        let id_list: HashSet<&str> = parse_id_list(ctx.str("idList")).into_iter().collect();
        let msg_bg = ctx.bool("messageBackgroundColor");
        let src_guild = msg.get("guild_id").and_then(json_str_id);
        let src_channel = msg.get("channel_id").and_then(json_str_id);
        let src_author = msg_author_id(msg);

        let mut existing_urls: HashSet<String> = HashSet::new();
        let mut existing_targets: HashSet<(String, String)> = HashSet::new();
        if let Some(arr) = msg.get("embeds").and_then(Value::as_array) {
            for e in arr {
                if let Some(u) = e.get("url").and_then(Value::as_str) {
                    existing_urls.insert(u.to_owned());
                    if let Some(parsed) = parse_discord_message_url(u) {
                        existing_targets.insert((parsed.channel_id, parsed.message_id));
                    }
                }
            }
        }

        let mut new_embeds = Vec::new();
        {
            let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            for link in links {
                if new_embeds.len() >= LINK_EMBED_MAX_EMBEDS_PER_MSG {
                    break;
                }
                if existing_urls.contains(&link.full_url)
                    || existing_targets.contains(&(link.channel_id.clone(), link.message_id.clone()))
                {
                    continue;
                }
                let raw_cached = cache.get(&link.channel_id, &link.message_id);
                // Strictly enforce guild/DM boundary isolation: never leak private DMs across
                // guilds or allow mismatched guild_id URLs to pull cached messages from another guild.
                if link.guild_id == "@me" && src_guild.is_some() {
                    continue;
                }
                // Without a fetch there is nothing to show for a message Discord did not hand us.
                let Some(t) = raw_cached else {
                    continue;
                };
                match t.guild_id.as_deref() {
                    Some(g) if g != link.guild_id => continue,
                    Some(_) => {}
                    // History pages carry no guild_id: accept only a link into the same guild (or DM)
                    // the linking message is in.
                    None => {
                        let here = src_guild.as_deref().unwrap_or("@me");
                        if here != link.guild_id {
                            continue;
                        }
                    }
                }
                let cached = Some(t);

                // Never trust unverified `link.guild_id` from untrusted message text to pass
                // `"whitelist"` mode! In whitelist mode, only check verified source/cached IDs.
                let allowed = match list_mode {
                    "whitelist" => {
                        let mut verified_ids: Vec<&str> = Vec::new();
                        if let Some(ref g) = src_guild {
                            verified_ids.push(g);
                        }
                        if let Some(ref c) = src_channel {
                            verified_ids.push(c);
                        }
                        if let Some(ref a) = src_author {
                            verified_ids.push(a);
                        }
                        if let Some(t) = cached {
                            verified_ids.push(&link.channel_id);
                            if let Some(ref a) = t.author_id {
                                verified_ids.push(a);
                            }
                            if let Some(ref g) = t.guild_id {
                                verified_ids.push(g);
                            }
                        }
                        verified_ids.iter().any(|id| id_list.contains(*id))
                    }
                    _ => {
                        let mut candidate_ids: Vec<&str> = vec![&link.guild_id, &link.channel_id];
                        if let Some(ref g) = src_guild {
                            candidate_ids.push(g);
                        }
                        if let Some(ref c) = src_channel {
                            candidate_ids.push(c);
                        }
                        if let Some(ref a) = src_author {
                            candidate_ids.push(a);
                        }
                        if let Some(t) = cached {
                            if let Some(ref a) = t.author_id {
                                candidate_ids.push(a);
                            }
                            if let Some(ref g) = t.guild_id {
                                candidate_ids.push(g);
                            }
                        }
                        !candidate_ids.iter().any(|id| id_list.contains(*id))
                    }
                };
                if !allowed {
                    continue;
                }

                // Discord skips `auto_moderation_message` embeds in chat (0x68e3532), so always rich.
                let embed_type = "rich";
                let color: u64 = if msg_bg { 0x313338 } else { 0x5865F2 };
                let timestamp = cached
                    .and_then(|t| t.timestamp.clone())
                    .or_else(|| snowflake_timestamp_ms(&link.message_id).map(format_iso8601_from_ms));

                let snippet = if t.content.is_empty() {
                    "(no text content)".to_owned()
                } else if t.content.chars().count() > 300 {
                    let truncated: String = t.content.chars().take(297).collect();
                    format!("{truncated}...")
                } else {
                    t.content.clone()
                };
                let (author_name, description) = (t.author_name.clone(), snippet);

                let mut embed = json!({
                    "type": embed_type,
                    "url": link.full_url,
                    "author": { "name": author_name },
                    "description": description,
                    "color": color,
                    "footer": {
                        "text": format!(
                            "MessageLinkEmbeds • {} • #{}",
                            embed_type,
                            link.channel_id
                        )
                    }
                });
                if let Some(ts) = timestamp {
                    if let Some(eobj) = embed.as_object_mut() {
                        eobj.insert("timestamp".to_owned(), Value::String(ts));
                    }
                }
                existing_targets.insert((link.channel_id, link.message_id));
                new_embeds.push(embed);
            }
        }

        if new_embeds.is_empty() {
            return false;
        }
        let Some(obj) = msg.as_object_mut() else {
            return false;
        };
        let embeds = obj
            .entry("embeds".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(arr) = embeds.as_array_mut() {
            arr.extend(new_embeds);
            true
        } else {
            false
        }
    }
}
