//! WhoReacted plugin: observes visible reaction pills via the UI tap, fetches reacting users
//! through Discord's authenticated REST API with bounded LRU/TTL caching and rate-limit backoff,
//! and renders reactor display names cleanly on each reaction pill.

use std::sync::{Arc, Mutex, PoisonError};
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::plugins::api::actions::{self, Method, RestError};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind, Ui, UiColor,
    UiNode, UiStyle, UiTarget,
};

use super::helpers::{is_snowflake, json_str_id};
use super::who_reacted_access::channel_is_read_only;
#[cfg(test)]
pub(super) use super::who_reacted_cache::format_reactor_names;
pub(super) use super::who_reacted_cache::{
    extract_reactors_from_reaction, parse_users_array, ReactionEmojiMeta, ReactorAvatar,
    WhoReactedCache,
};
#[cfg(test)]
pub(super) use super::who_reacted_cache::{WHO_REACTED_CACHE_CAPACITY, WHO_REACTED_CACHE_TTL};

const WHO_REACTED_FETCH_LIMIT: usize = 100;
const WHO_REACTED_MAX_AVATARS: usize = 5;
const WHO_REACTED_MAX_IN_FLIGHT: usize = 3;

const REACTION_PILL: UiTarget = UiTarget::IdPrefix("reaction-");
const TARGETS: &[UiTarget] = &[REACTION_PILL];

#[cfg(test)]
static TEST_REFRESH_COUNT: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
pub(super) fn take_who_reacted_refresh_count_for_tests() -> usize {
    TEST_REFRESH_COUNT.swap(0, Ordering::AcqRel)
}

fn request_who_reacted_refresh() {
    #[cfg(test)]
    TEST_REFRESH_COUNT.fetch_add(1, Ordering::AcqRel);
    #[cfg(not(test))]
    crate::ui_tap::request_refresh();
}

static WHO_REACTED_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "clickableAvatars",
        label: "Clickable Avatars",
        description: "While this is enabled, clicking a reacting user's avatar will open their profile instead of adding the reaction",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
    SettingDef {
        key: "reactionLimit",
        label: "Reaction Limit",
        description: "Only show for messages with at most this many reactions",
        kind: SettingKind::Number {
            default: 8.0,
            min: 1.0,
            max: 10.0,
            step: 1.0,
            unit: "",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "reactorLimit",
        label: "Reactor Limit",
        description: "Only show for reactions with at most this many users who reacted (0 to always show)",
        kind: SettingKind::Number {
            default: 0.0,
            min: 0.0,
            max: 1000.0,
            step: 1.0,
            unit: "",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "disableReadOnlyChannels",
        label: "Disable Read Only Channels",
        description: "Disable showing for messages sent in channels that you cannot send messages, such as announcement channels",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
];

static WHO_REACTED_SPEC: PluginSpec = PluginSpec {
    id: "whoReacted",
    name: "WhoReacted",
    description: "Renders the avatars of users who reacted to a message",
    authors: &["GibsonHF"],
    tags: &["Reactions", "Chat", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::INCOMING_MESSAGE.0 | HookCaps::GATEWAY.0 | HookCaps::UI.0),
    settings: WHO_REACTED_SETTINGS,
};

/// Parses Discord's reaction pill element id (`reaction-<msg_id>-<emoji>-n`, `-b`, or `-<index>`)
/// into `(msg_id, emoji_part)`. Rejects non-pill controls like `reaction-add-<msg_id>`.
pub(super) fn parse_reaction_element_id(
    id_name: &str,
    ancestor_msg_id: Option<u64>,
) -> Option<(String, String)> {
    let rest = id_name.strip_prefix("reaction-")?;
    if rest.is_empty()
        || rest.starts_with("add-")
        || rest.starts_with("tooltip-")
        || rest.starts_with("count-")
        || rest.starts_with("picker-")
    {
        return None;
    }
    let (msg_id, after_msg) = match rest.split_once('-') {
        Some((head, tail)) if is_snowflake(head) => (head.to_owned(), tail),
        _ => (ancestor_msg_id?.to_string(), rest),
    };
    if after_msg.is_empty() {
        return None;
    }
    let emoji = match after_msg.rsplit_once('-') {
        Some((left, suffix))
            if !left.is_empty()
                && (suffix == "n"
                    || suffix == "b"
                    || (!suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))) =>
        {
            left
        }
        _ => after_msg,
    };
    if emoji.is_empty() {
        return None;
    }
    Some((msg_id, emoji.to_owned()))
}

/// Percent-encodes a Discord reaction `{emoji}` REST path segment (RFC 3986 unreserved + `:`).
pub(super) fn encode_reaction_emoji_segment(emoji: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(emoji.len() * 3);
    for &b in emoji.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn dispatch_reaction_fetch(
    cache_arc: Arc<Mutex<WhoReactedCache>>,
    channel_id: String,
    key: (String, String),
    api_emoji: String,
    generation: u64,
) {
    let encoded = encode_reaction_emoji_segment(&api_emoji);
    if encoded.is_empty() || !is_snowflake(&channel_id) || !is_snowflake(&key.0) {
        cache_arc
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .in_flight
            .remove(&key);
        return;
    }
    let path = format!(
        "/channels/{channel_id}/messages/{}/reactions/{encoded}?limit={WHO_REACTED_FETCH_LIMIT}",
        key.0
    );
    let cache_for_cb = Arc::clone(&cache_arc);
    let key_for_cb = key.clone();
    let queued = actions::rest(Method::Get, &path, None, move |res| {
        let done_at = Instant::now();
        let mut should_refresh = false;
        {
            let mut cache = cache_for_cb.lock().unwrap_or_else(PoisonError::into_inner);
            cache.in_flight.remove(&key_for_cb);
            if cache.generation != generation {
                return;
            }
            match res {
                Ok(resp) if (200..300).contains(&resp.status) => {
                    let parsed = serde_json::from_slice::<Value>(&resp.body)
                        .ok()
                        .and_then(|v| v.as_array().map(|a| parse_users_array(a)))
                        .unwrap_or_default();
                    should_refresh = !parsed.is_empty()
                        || cache
                            .reactors
                            .get(&key_for_cb)
                            .is_some_and(|v| !v.is_empty());
                    cache.record(key_for_cb.0, key_for_cb.1, parsed, done_at);
                }
                Err(RestError::RateLimited { retry_after }) => {
                    let wait = Duration::from_secs_f64(retry_after.clamp(1.0, 300.0));
                    cache.backoff_until = Some(done_at + wait);
                }
                _ => {
                    cache.record(key_for_cb.0, key_for_cb.1, Vec::new(), done_at);
                }
            }
        }
        if should_refresh {
            request_who_reacted_refresh();
        }
    });
    if !queued {
        cache_arc
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .in_flight
            .remove(&key);
    }
}

pub(super) struct WhoReactedPlugin {
    pub(super) cache: Arc<Mutex<WhoReactedCache>>,
}

impl WhoReactedPlugin {
    pub(super) fn new() -> Self {
        Self {
            cache: Arc::new(Mutex::new(WhoReactedCache::default())),
        }
    }

    #[cfg(test)]
    pub(super) fn observe_reaction_pill(
        &self,
        msg_id: &str,
        raw_emoji: &str,
        now: Instant,
    ) -> Option<String> {
        self.observe_reactors(msg_id, raw_emoji, None, now)
            .and_then(|list| format_reactor_names(&list))
    }

    /// Evaluates a visible reaction pill `(msg_id, raw_emoji)` at `now`: returns the cached
    /// reactors, and enqueues at most one REST fetch on a cache miss when not throttled.
    pub(super) fn observe_reactors(
        &self,
        msg_id: &str,
        raw_emoji: &str,
        a11y_label: Option<&str>,
        now: Instant,
    ) -> Option<Vec<ReactorAvatar>> {
        let (cached, plan) = {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            let (emoji_key, api_emoji) = cache.resolve_api_emoji(msg_id, raw_emoji, a11y_label);
            let key = (msg_id.to_owned(), emoji_key);
            let cached = cache.reactors.get(&key).filter(|l| !l.is_empty()).cloned();

            let should_fetch = !cache.is_fresh(&key, now)
                && !cache.in_flight.contains(&key)
                && cache.in_flight.len() < WHO_REACTED_MAX_IN_FLIGHT
                && cache.backoff_until.is_none_or(|until| now >= until);

            let plan = if should_fetch {
                cache.in_flight.insert(key.clone());
                let channel = cache.msg_channels.get(msg_id).cloned();
                let generation = cache.generation;
                Some((channel, key, api_emoji, generation))
            } else {
                None
            };
            (cached, plan)
        };

        if let Some((channel_opt, key, api_emoji, generation)) = plan {
            match channel_opt {
                Some(channel_id) => {
                    dispatch_reaction_fetch(
                        Arc::clone(&self.cache),
                        channel_id,
                        key,
                        api_emoji,
                        generation,
                    );
                }
                None => {
                    let cache_arc = Arc::clone(&self.cache);
                    let key_for_cb = key.clone();
                    let queued = actions::visible_channel(move |ch_opt| {
                        let resolved = {
                            let mut cache =
                                cache_arc.lock().unwrap_or_else(PoisonError::into_inner);
                            if cache.generation != generation {
                                cache.in_flight.remove(&key_for_cb);
                                return;
                            }
                            match ch_opt.filter(|&id| id != 0) {
                                Some(ch_id) => {
                                    let cid = ch_id.to_string();
                                    cache.record_msg_meta(
                                        key_for_cb.0.clone(),
                                        Some(cid.clone()),
                                        Vec::new(),
                                    );
                                    Some(cid)
                                }
                                None => {
                                    cache.in_flight.remove(&key_for_cb);
                                    None
                                }
                            }
                        };
                        if let Some(cid) = resolved {
                            dispatch_reaction_fetch(
                                cache_arc,
                                cid,
                                key_for_cb,
                                api_emoji,
                                generation,
                            );
                        }
                    });
                    if !queued {
                        self.cache
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .in_flight
                            .remove(&key);
                    }
                }
            }
        }
        cached
    }

    fn passes_limits(&self, msg_id: &str, ctx: &PluginContext<'_>) -> bool {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if cache
            .msg_emojis
            .get(msg_id)
            .is_some_and(|emojis| emojis.len() > ctx.usize("reactionLimit"))
        {
            return false;
        }
        if !ctx.bool("disableReadOnlyChannels") {
            return true;
        }
        match cache.msg_channels.get(msg_id).and_then(|c| c.parse().ok()) {
            Some(channel) => !channel_is_read_only(channel),
            None => true,
        }
    }
}

impl NativePlugin for WhoReactedPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &WHO_REACTED_SPEC
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TARGETS
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let Some(msg_id) = msg.get("id").and_then(json_str_id) else {
            return false;
        };
        let channel_id = msg.get("channel_id").and_then(json_str_id);
        let reactions = msg.get("reactions").and_then(Value::as_array);

        let mut metas = Vec::new();
        let mut inline_reactors: Vec<(String, Vec<ReactorAvatar>)> = Vec::new();
        if let Some(arr) = reactions {
            for reaction in arr {
                let emoji_id = reaction.get("emoji").and_then(|e| e.get("id")).and_then(json_str_id);
                let emoji_name = reaction
                    .get("emoji")
                    .and_then(|e| e.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if emoji_id.is_some() || !emoji_name.is_empty() {
                    let meta = ReactionEmojiMeta {
                        id: emoji_id,
                        name: emoji_name,
                    };
                    let key = meta.key();
                    let extracted = extract_reactors_from_reaction(reaction);
                    if !extracted.is_empty() {
                        inline_reactors.push((key, extracted));
                    }
                    metas.push(meta);
                }
            }
        }

        if channel_id.is_some() || !metas.is_empty() || !inline_reactors.is_empty() {
            let now = Instant::now();
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.record_msg_meta(msg_id.clone(), channel_id, metas);
            for (emoji_key, avatars) in inline_reactors {
                cache.record(msg_id.clone(), emoji_key, avatars, now);
            }
        }

        false
    }

    fn on_gateway_event(&self, event: &str, payload: &Value, ctx: &PluginContext<'_>) {
        if !matches!(
            event,
            "MESSAGE_REACTION_ADD"
                | "MESSAGE_REACTION_REMOVE"
                | "MESSAGE_REACTION_REMOVE_ALL"
                | "MESSAGE_REACTION_REMOVE_EMOJI"
        ) {
            return;
        }
        let Some(msg_id) = payload.get("message_id").and_then(json_str_id) else {
            return;
        };
        let emoji_key = payload.get("emoji").and_then(|e| {
            e.get("id")
                .and_then(json_str_id)
                .or_else(|| e.get("name").and_then(Value::as_str).map(str::to_owned))
        });
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(cid) = payload.get("channel_id").and_then(json_str_id) {
                cache.record_msg_meta(msg_id.clone(), Some(cid), Vec::new());
            }
            cache.invalidate_message(&msg_id, emoji_key.as_deref());
        }
        ctx.refresh_ui();
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        let Some(id_name) = node.id_name() else {
            return;
        };
        let Some((msg_id, raw_emoji)) =
            parse_reaction_element_id(id_name, node.ancestor_number("msg"))
        else {
            return;
        };
        if !self.passes_limits(&msg_id, ctx) {
            return;
        }
        let Some(reactors) =
            self.observe_reactors(&msg_id, &raw_emoji, node.label(), Instant::now())
        else {
            return;
        };
        let limit = ctx.usize("reactorLimit");
        if limit != 0 && reactors.len() > limit {
            return;
        }
        let mut items: Vec<Ui> = reactors
            .iter()
            .take(WHO_REACTED_MAX_AVATARS)
            .map(|r| Ui::avatar(r.avatar_url.clone(), 16.0))
            .collect();
        if reactors.len() > WHO_REACTED_MAX_AVATARS {
            let extra = reactors.len() - WHO_REACTED_MAX_AVATARS;
            items.push(Ui::text(format!("+{extra}")).color(UiColor::Muted).size(11.0));
        }
        node.push(&Ui::row(2.0, items).styled(UiStyle::new().margin(0.0, 0.0, 0.0, 6.0)));
    }
}
