//! Bounded link target cache and Discord message URL parser for `MessageLinkEmbeds`.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::plugins::api::transform_outside_code;

use super::helpers::is_snowflake;

const LINK_EMBED_CACHE_CAPACITY: usize = 512;

#[derive(Clone, Debug)]
pub(super) struct CachedLinkTarget {
    pub(super) guild_id: Option<String>,
    pub(super) author_id: Option<String>,
    pub(super) author_name: String,
    pub(super) content: String,
    pub(super) timestamp: Option<String>,
}

#[derive(Default)]
pub(super) struct LinkEmbedCache {
    map: HashMap<(String, String), CachedLinkTarget>,
    order: VecDeque<(String, String)>,
    pub(super) last_clear_token: String,
}

impl LinkEmbedCache {
    pub(super) fn insert(&mut self, channel_id: String, msg_id: String, mut target: CachedLinkTarget) {
        let key = (channel_id, msg_id);
        // A later copy without guild_id (history page, reply target, own send answer) must not
        // forget the guild an earlier copy told us.
        if target.guild_id.is_none() {
            target.guild_id = self.map.get(&key).and_then(|old| old.guild_id.clone());
        }
        if !self.map.contains_key(&key) {
            self.order.push_back(key.clone());
            while self.order.len() > LINK_EMBED_CACHE_CAPACITY {
                if let Some(oldest) = self.order.pop_front() {
                    self.map.remove(&oldest);
                }
            }
        }
        self.map.insert(key, target);
    }

    pub(super) fn get(&self, channel_id: &str, msg_id: &str) -> Option<&CachedLinkTarget> {
        self.map.get(&(channel_id.to_owned(), msg_id.to_owned()))
    }

    pub(super) fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    pub(super) fn clear_if_token_changed(&mut self, raw_token: &str) -> bool {
        let token = raw_token.trim();
        if token == self.last_clear_token {
            return false;
        }
        self.last_clear_token = token.to_owned();
        if !token.is_empty() {
            self.clear();
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DiscordMessageLink {
    pub(super) full_url: String,
    pub(super) guild_id: String,
    pub(super) channel_id: String,
    pub(super) message_id: String,
}

pub(super) fn extract_discord_message_links(content: &str) -> Vec<DiscordMessageLink> {
    let mut links = Vec::new();
    let mut seen_targets: HashSet<(String, String)> = HashSet::new();
    let _ = transform_outside_code(content, |chunk| {
        let mut rest = chunk;
        while let Some(pos) = rest.find("http://").into_iter().chain(rest.find("https://")).min() {
            let after = &rest[pos..];
            let end = after
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '<' | '>' | ')' | ']' | '"' | '\'')
                })
                .unwrap_or(after.len());
            let candidate = after[..end].trim_end_matches(['.', ',', ';', '!', '?']);
            if let Some(parsed) = parse_discord_message_url(candidate) {
                if seen_targets.insert((parsed.channel_id.clone(), parsed.message_id.clone())) {
                    links.push(parsed);
                }
            }
            rest = &after[end..];
        }
        String::new()
    });
    links
}

pub(super) fn parse_discord_message_url(url: &str) -> Option<DiscordMessageLink> {
    let without_scheme = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, path_and_query) = without_scheme.split_once('/')?;
    let host_lower = host.to_ascii_lowercase();
    let is_discord = matches!(
        host_lower.as_str(),
        "discord.com"
            | "www.discord.com"
            | "canary.discord.com"
            | "ptb.discord.com"
            | "discordapp.com"
            | "canary.discordapp.com"
            | "ptb.discordapp.com"
    );
    if !is_discord {
        return None;
    }
    let path = path_and_query
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_end_matches('/');
    let mut parts = path.split('/');
    if parts.next()? != "channels" {
        return None;
    }
    let guild_id = parts.next()?;
    let channel_id = parts.next()?;
    let message_id = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if guild_id != "@me" && !is_snowflake(guild_id) {
        return None;
    }
    if !is_snowflake(channel_id) || !is_snowflake(message_id) {
        return None;
    }
    Some(DiscordMessageLink {
        full_url: url.to_owned(),
        guild_id: guild_id.to_owned(),
        channel_id: channel_id.to_owned(),
        message_id: message_id.to_owned(),
    })
}
