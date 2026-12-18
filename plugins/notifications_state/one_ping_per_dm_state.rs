//! Caches and settings of `OnePingPerDM`.

use std::collections::{HashMap, VecDeque};

use serde_json::Value;

use crate::plugins::api::PluginContext;

use super::helpers::MAX_CACHE_ENTRIES;
use super::one_ping_per_dm::DmChannelKind;

/// Settings of the running plugin, read when a message sound is about to play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnePingSettings {
    pub user_dms: bool,
    pub group_dms: bool,
    pub allow_mentions: bool,
    pub allow_everyone: bool,
}

impl OnePingSettings {
    pub fn from_ctx(ctx: &PluginContext<'_>) -> Self {
        let affect = ctx.str("channelToAffect");
        Self {
            user_dms: matches!(affect, "both_dms" | "user_dm"),
            group_dms: matches!(affect, "both_dms" | "group_dm"),
            allow_mentions: ctx.bool("allowMentions"),
            allow_everyone: ctx.bool("allowEveryone"),
        }
    }
}

/// What the incoming message parser saw about a message, and the decision once its sound played.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct MessageFacts {
    pub(super) kind: Option<DmChannelKind>,
    pub(super) mentions_me: bool,
    pub(super) mentions_everyone: bool,
    pub(super) muted: Option<bool>,
}

#[derive(Default)]
pub(super) struct RecentMessages {
    facts: HashMap<u64, MessageFacts>,
    order: VecDeque<u64>,
}

impl RecentMessages {
    pub(super) fn entry(&mut self, message_id: u64) -> &mut MessageFacts {
        if !self.facts.contains_key(&message_id) {
            while self.order.len() >= MAX_CACHE_ENTRIES {
                if let Some(oldest) = self.order.pop_front() {
                    self.facts.remove(&oldest);
                }
            }
            self.order.push_back(message_id);
        }
        self.facts.entry(message_id).or_default()
    }

    pub(super) fn clear(&mut self) {
        self.facts.clear();
        self.order.clear();
    }
}

#[derive(Default)]
pub(super) struct KnownDmChannels {
    kinds: HashMap<String, DmChannelKind>,
    order: VecDeque<String>,
}

impl KnownDmChannels {
    pub(super) fn insert(&mut self, channel_id: String, kind: DmChannelKind) {
        if !self.kinds.contains_key(&channel_id) {
            while self.order.len() >= MAX_CACHE_ENTRIES {
                if let Some(oldest) = self.order.pop_front() {
                    self.kinds.remove(&oldest);
                }
            }
            self.order.push_back(channel_id.clone());
        }
        self.kinds.insert(channel_id, kind);
    }

    pub(super) fn remove(&mut self, channel_id: &str) {
        if self.kinds.remove(channel_id).is_some() {
            if let Some(pos) = self.order.iter().position(|id| id == channel_id) {
                self.order.remove(pos);
            }
        }
    }

    pub(super) fn get(&self, channel_id: &str) -> Option<DmChannelKind> {
        self.kinds.get(channel_id).copied()
    }

    pub(super) fn clear(&mut self) {
        self.kinds.clear();
        self.order.clear();
    }
}

pub(super) fn json_id(v: Option<&Value>) -> Option<String> {
    let v = v?;
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| v.as_u64().map(|n| n.to_string()))
}

pub(super) fn json_u64(v: Option<&Value>) -> Option<u64> {
    json_id(v)?.parse().ok()
}

pub(super) fn dm_kind_from_channel_type(channel_type: u64) -> Option<DmChannelKind> {
    match channel_type {
        1 => Some(DmChannelKind::UserDm),
        3 => Some(DmChannelKind::GroupDm),
        _ => None,
    }
}

/// DM kind of a message from its own fields; `None` for server messages and unknown channels.
pub(super) fn message_dm_kind(msg: &Value) -> Option<DmChannelKind> {
    if msg
        .get("guild_id")
        .and_then(Value::as_str)
        .is_some_and(|g| !g.is_empty())
    {
        return None;
    }
    if let Some(ch_type) = msg.get("channel_type").and_then(Value::as_u64) {
        return dm_kind_from_channel_type(ch_type);
    }
    let recipients = msg.get("recipients").and_then(Value::as_array)?;
    let kind = if recipients.len() > 1 {
        DmChannelKind::GroupDm
    } else {
        DmChannelKind::UserDm
    };
    (!recipients.is_empty()).then_some(kind)
}

pub(super) fn infer_dm_kind_from_message(msg: &Value) -> DmChannelKind {
    if msg
        .get("guild_id")
        .and_then(Value::as_str)
        .is_some_and(|g| !g.is_empty())
    {
        return DmChannelKind::GuildChannel;
    }
    match msg.get("channel_type").and_then(Value::as_u64) {
        Some(3) => DmChannelKind::GroupDm,
        Some(1) => DmChannelKind::UserDm,
        _ => {
            let is_group = msg
                .get("recipients")
                .and_then(Value::as_array)
                .is_some_and(|r| r.len() > 1);
            if is_group {
                DmChannelKind::GroupDm
            } else {
                DmChannelKind::UserDm
            }
        }
    }
}
