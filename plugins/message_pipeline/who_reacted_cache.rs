//! Bounded LRU/TTL cache, user array parsing, and formatting helpers for `WhoReacted`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::helpers::{is_snowflake, is_valid_avatar_hash, json_str_id, truncate_utf8_bytes};

#[cfg(test)]
pub(super) const WHO_REACTED_CACHE_CAPACITY: usize = 512;
#[cfg(not(test))]
const WHO_REACTED_CACHE_CAPACITY: usize = 512;
const WHO_REACTED_MAX_REACTORS_PER_ENTRY: usize = 100;
#[cfg(test)]
const WHO_REACTED_MAX_DISPLAY_NAMES: usize = 3;
/// Minimum cache TTL between REST refreshes for the same reaction (never polls faster than 1/min).
pub(super) const WHO_REACTED_CACHE_TTL: Duration = Duration::from_secs(120);
/// Cooldown after a non-rate-limit REST failure (403/404/transport) to prevent retry loops.
const WHO_REACTED_ERROR_TTL: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct ReactorAvatar {
    user_id: String,
    pub(super) username: String,
    pub(super) avatar_url: String,
}

#[derive(Clone, Debug)]
pub(super) struct ReactionEmojiMeta {
    pub(super) id: Option<String>,
    pub(super) name: String,
}

impl ReactionEmojiMeta {
    pub(super) fn api_token(&self) -> String {
        match &self.id {
            Some(id) if !self.name.is_empty() => format!("{}:{id}", self.name),
            Some(id) => format!("e:{id}"),
            None => self.name.clone(),
        }
    }

    pub(super) fn key(&self) -> String {
        self.id.clone().unwrap_or_else(|| self.name.clone())
    }
}

#[derive(Default)]
pub(super) struct WhoReactedCache {
    pub(super) reactors: HashMap<(String, String), Vec<ReactorAvatar>>,
    order: VecDeque<(String, String)>,
    fetched_at: HashMap<(String, String), Instant>,
    pub(super) msg_channels: HashMap<String, String>,
    msg_order: VecDeque<String>,
    pub(super) msg_emojis: HashMap<String, Vec<ReactionEmojiMeta>>,
    pub(super) in_flight: HashSet<(String, String)>,
    pub(super) backoff_until: Option<Instant>,
    pub(super) generation: u64,
}

impl WhoReactedCache {
    pub(super) fn clear(&mut self) {
        self.reactors.clear();
        self.order.clear();
        self.fetched_at.clear();
        self.msg_channels.clear();
        self.msg_order.clear();
        self.msg_emojis.clear();
        self.in_flight.clear();
        self.backoff_until = None;
        self.generation = self.generation.wrapping_add(1);
    }

    pub(super) fn record_msg_meta(
        &mut self,
        msg_id: String,
        channel_id: Option<String>,
        emojis: Vec<ReactionEmojiMeta>,
    ) {
        let valid_cid = channel_id.filter(|c| is_snowflake(c));
        if valid_cid.is_none() && emojis.is_empty() {
            return;
        }
        if !self.msg_channels.contains_key(&msg_id) && !self.msg_emojis.contains_key(&msg_id) {
            self.msg_order.push_back(msg_id.clone());
            while self.msg_order.len() > WHO_REACTED_CACHE_CAPACITY {
                if let Some(old) = self.msg_order.pop_front() {
                    self.msg_channels.remove(&old);
                    self.msg_emojis.remove(&old);
                }
            }
        }
        if let Some(cid) = valid_cid {
            self.msg_channels.insert(msg_id.clone(), cid);
        }
        if !emojis.is_empty() {
            self.msg_emojis.insert(msg_id, emojis);
        }
    }

    pub(super) fn record(
        &mut self,
        msg_id: String,
        emoji_key: String,
        mut avatars: Vec<ReactorAvatar>,
        now: Instant,
    ) {
        avatars.truncate(WHO_REACTED_MAX_REACTORS_PER_ENTRY);
        let key = (msg_id, emoji_key);
        if !self.reactors.contains_key(&key) {
            self.order.push_back(key.clone());
            while self.order.len() > WHO_REACTED_CACHE_CAPACITY {
                if let Some(evicted) = self.order.pop_front() {
                    self.reactors.remove(&evicted);
                    self.fetched_at.remove(&evicted);
                }
            }
        }
        self.fetched_at.insert(key.clone(), now);
        self.reactors.insert(key, avatars);
    }

    pub(super) fn invalidate_message(&mut self, msg_id: &str, emoji_filter: Option<&str>) {
        self.fetched_at.retain(|(mid, ek), _| {
            if mid != msg_id {
                return true;
            }
            emoji_filter.is_some_and(|want| ek != want)
        });
    }

    pub(super) fn resolve_api_emoji(
        &self,
        msg_id: &str,
        raw_emoji: &str,
        a11y_label: Option<&str>,
    ) -> (String, String) {
        if let Some(list) = self.msg_emojis.get(msg_id) {
            if let Some(found) = list.iter().find(|e| {
                e.id.as_deref() == Some(raw_emoji)
                    || e.name == raw_emoji
                    || e.api_token() == raw_emoji
            }) {
                return (found.key(), found.api_token());
            }
        }
        if let Some((_, id)) = raw_emoji.rsplit_once(':') {
            if is_snowflake(id) {
                return (id.to_owned(), raw_emoji.to_owned());
            }
        }
        if is_snowflake(raw_emoji) {
            let name = a11y_label
                .and_then(|lbl| lbl.split(',').next())
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 64
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                })
                .unwrap_or("e");
            return (raw_emoji.to_owned(), format!("{name}:{raw_emoji}"));
        }
        (raw_emoji.to_owned(), raw_emoji.to_owned())
    }

    pub(super) fn is_fresh(&self, key: &(String, String), now: Instant) -> bool {
        let Some(&ts) = self.fetched_at.get(key) else {
            return false;
        };
        let ttl = if self.reactors.get(key).is_some_and(|v| !v.is_empty()) {
            WHO_REACTED_CACHE_TTL
        } else {
            WHO_REACTED_ERROR_TTL
        };
        now.saturating_duration_since(ts) < ttl
    }

    #[cfg(test)]
    pub(super) fn get(&self, msg_id: &str, emoji_key: &str) -> Option<&[ReactorAvatar]> {
        self.reactors
            .get(&(msg_id.to_owned(), emoji_key.to_owned()))
            .map(Vec::as_slice)
    }
}

/// Formats reactor display names concisely for inline rendering on a reaction pill.
#[cfg(test)]
pub(super) fn format_reactor_names(reactors: &[ReactorAvatar]) -> Option<String> {
    if reactors.is_empty() {
        return None;
    }
    let shown = reactors.len().min(WHO_REACTED_MAX_DISPLAY_NAMES);
    let mut out = String::new();
    for (idx, r) in reactors.iter().take(shown).enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(&r.username);
    }
    if reactors.len() > shown {
        out.push_str(&format!(" +{}", reactors.len() - shown));
    }
    Some(out)
}

fn discord_avatar_url(user_id: &str, avatar_hash: Option<&str>) -> String {
    if is_snowflake(user_id) {
        if let Some(hash) = avatar_hash.filter(|h| is_valid_avatar_hash(h)) {
            let ext = if hash.starts_with("a_") { "gif" } else { "webp" };
            return format!("https://cdn.discordapp.com/avatars/{user_id}/{hash}.{ext}?size=32");
        }
    }
    let raw_id: u64 = user_id.parse().unwrap_or(0);
    let idx = (raw_id >> 22) % 6;
    format!("https://cdn.discordapp.com/embed/avatars/{idx}.png")
}

pub(super) fn parse_users_array(arr: &[Value]) -> Vec<ReactorAvatar> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for u in arr {
        if out.len() >= WHO_REACTED_MAX_REACTORS_PER_ENTRY {
            break;
        }
        let Some(uid) = u.get("id").and_then(json_str_id) else {
            continue;
        };
        if !is_snowflake(&uid) || !seen.insert(uid.clone()) {
            continue;
        }
        let username = truncate_utf8_bytes(
            u.get("global_name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| u.get("username").and_then(Value::as_str))
                .unwrap_or("User"),
            64,
        );
        let avatar_hash = u.get("avatar").and_then(Value::as_str);
        out.push(ReactorAvatar {
            avatar_url: discord_avatar_url(&uid, avatar_hash),
            user_id: uid,
            username,
        });
    }
    out
}

pub(super) fn extract_reactors_from_reaction(reaction: &Value) -> Vec<ReactorAvatar> {
    for field in ["users", "reactors"] {
        if let Some(arr) = reaction.get(field).and_then(Value::as_array) {
            let parsed = parse_users_array(arr);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    Vec::new()
}
