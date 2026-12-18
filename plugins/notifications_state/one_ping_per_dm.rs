//! OnePingPerDM plugin.

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex, PoisonError, RwLock};

use serde_json::Value;

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
};

use super::helpers::MAX_CACHE_ENTRIES;
pub(super) use super::one_ping_per_dm_state::infer_dm_kind_from_message;
use super::one_ping_per_dm_state::{
    dm_kind_from_channel_type, json_id, json_u64, message_dm_kind, KnownDmChannels,
    OnePingSettings, RecentMessages,
};

// ---------------------------------------------------------------------------
// 12. OnePingPerDM
// ---------------------------------------------------------------------------

static ONE_PING_CHANNEL_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Both",
        value: "both_dms",
    },
    SelectChoice {
        label: "User DMs",
        value: "user_dm",
    },
    SelectChoice {
        label: "Group DMs",
        value: "group_dm",
    },
];

static ONE_PING_PER_DM_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "channelToAffect",
        label: "Channel To Affect",
        description: "Select the type of DM for the plugin to affect",
        kind: SettingKind::Select {
            default: "both_dms",
            options: ONE_PING_CHANNEL_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "allowMentions",
        label: "Allow Mentions",
        description: "Receive audio pings for @mentions",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "allowEveryone",
        label: "Allow Everyone",
        description: "Receive audio pings for @everyone and @here in group DMs",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
];

pub static ONE_PING_PER_DM_SPEC: PluginSpec = PluginSpec {
    id: "onePingPerDM",
    name: "OnePingPerDM",
    description: "If unread messages are sent by a user in DMs multiple times, you'll only receive one audio ping. Read the messages to reset the limit",
    authors: &["GibsonHF"],
    tags: &["Notifications", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::INCOMING_MESSAGE.0
            | HookCaps::NOTIFICATIONS.0
            | HookCaps::SOUND.0
            | HookCaps::GATEWAY.0
            | HookCaps::MESSAGE_ALERT.0,
    ),
    settings: ONE_PING_PER_DM_SETTINGS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DmChannelKind {
    UserDm,
    GroupDm,
    GuildChannel,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DmPingChannelState {
    pub pinged_once: bool,
    pub suppressed_pings: u32,
    pub last_message_id: Option<String>,
}

/// Per-DM-channel notification deduplication tracker honoring `channelToAffect`, `allowMentions`,
/// and `allowEveryone`.
#[derive(Clone, Debug, Default)]
pub struct OnePingTracker {
    pub(super) channels: HashMap<String, DmPingChannelState>,
    pub(super) order: VecDeque<String>,
}

impl OnePingTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates whether an incoming message should trigger an audio ping and updates unread state.
    pub fn should_play_ping(
        &mut self,
        channel_id: &str,
        kind: DmChannelKind,
        is_direct_mention: bool,
        mentions_everyone: bool,
        message_id: Option<&str>,
        ctx: &PluginContext<'_>,
    ) -> bool {
        self.should_play(
            channel_id,
            kind,
            is_direct_mention,
            mentions_everyone,
            message_id,
            &OnePingSettings::from_ctx(ctx),
        )
    }

    fn should_play(
        &mut self,
        channel_id: &str,
        kind: DmChannelKind,
        is_direct_mention: bool,
        mentions_everyone: bool,
        message_id: Option<&str>,
        settings: &OnePingSettings,
    ) -> bool {
        let affected = match kind {
            DmChannelKind::UserDm => settings.user_dms,
            DmChannelKind::GroupDm => settings.group_dms,
            DmChannelKind::GuildChannel => false,
        };
        if !affected {
            return true;
        }

        if !self.channels.contains_key(channel_id) {
            while self.channels.len() >= MAX_CACHE_ENTRIES {
                if let Some(oldest) = self.order.pop_front() {
                    self.channels.remove(&oldest);
                } else if let Some(any_key) = self.channels.keys().next().cloned() {
                    self.channels.remove(&any_key);
                } else {
                    break;
                }
            }
            self.order.push_back(channel_id.to_owned());
        }

        let entry = self.channels.entry(channel_id.to_owned()).or_default();
        if let Some(mid) = message_id {
            entry.last_message_id = Some(mid.to_owned());
        }

        if is_direct_mention && settings.allow_mentions {
            entry.pinged_once = true;
            return true;
        }
        if mentions_everyone && kind == DmChannelKind::GroupDm && settings.allow_everyone {
            entry.pinged_once = true;
            return true;
        }

        if !entry.pinged_once {
            entry.pinged_once = true;
            true
        } else {
            entry.suppressed_pings = entry.suppressed_pings.saturating_add(1);
            false
        }
    }

    /// Resets the unread ping limit for `channel_id` once the user reads messages in that DM.
    pub fn mark_channel_read(&mut self, channel_id: &str) {
        if self.channels.remove(channel_id).is_some() {
            if let Some(pos) = self.order.iter().position(|id| id == channel_id) {
                self.order.remove(pos);
            }
        }
    }

    /// Returns the tracked state for a DM channel if unread pings have been seen.
    pub fn channel_state(&self, channel_id: &str) -> Option<&DmPingChannelState> {
        self.channels.get(channel_id)
    }

    pub fn clear(&mut self) {
        self.channels.clear();
        self.order.clear();
    }
}

static ONE_PING_TRACKER: LazyLock<Mutex<OnePingTracker>> =
    LazyLock::new(|| Mutex::new(OnePingTracker::new()));

/// `None` while the plugin is off.
static ONE_PING_SETTINGS: RwLock<Option<OnePingSettings>> = RwLock::new(None);

static RECENT_MESSAGES: LazyLock<Mutex<RecentMessages>> =
    LazyLock::new(|| Mutex::new(RecentMessages::default()));

static KNOWN_DM_CHANNELS: LazyLock<Mutex<KnownDmChannels>> =
    LazyLock::new(|| Mutex::new(KnownDmChannels::default()));

fn remember_dm_channels(channels: &[Value]) {
    let mut known = KNOWN_DM_CHANNELS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    for ch in channels {
        let Some(id) = json_id(ch.get("id")) else {
            continue;
        };
        if let Some(kind) = ch
            .get("type")
            .and_then(Value::as_u64)
            .and_then(dm_kind_from_channel_type)
        {
            known.insert(id, kind);
        }
    }
}

/// Whether `OnePingPerDM` is currently enabled.
pub fn is_one_ping_per_dm_enabled() -> bool {
    ONE_PING_SETTINGS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some()
}

/// Whether the message sound for `message_id` in `channel_id`, about to play right now, must be
/// silent: `OnePingPerDM` lets only the first unread message of a DM ping.
pub fn should_mute_message_ping(channel_id: u64, message_id: u64) -> bool {
    let Some(settings) = *ONE_PING_SETTINGS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
    else {
        return false;
    };
    let channel = channel_id.to_string();
    let known = KNOWN_DM_CHANNELS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&channel);
    let mut recent = RECENT_MESSAGES
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let facts = recent.entry(message_id);
    if let Some(muted) = facts.muted {
        return muted;
    }
    let Some(kind) = known.or(facts.kind) else {
        return false;
    };
    let play = ONE_PING_TRACKER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .should_play(
            &channel,
            kind,
            facts.mentions_me,
            facts.mentions_everyone,
            Some(&message_id.to_string()),
            &settings,
        );
    facts.muted = Some(!play);
    !play
}

/// Resets the global `OnePingPerDM` state for a channel when it is read.
pub fn one_ping_mark_read(channel_id: &str) {
    ONE_PING_TRACKER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_channel_read(channel_id);
}

pub(super) struct OnePingPerDmPlugin;

impl NativePlugin for OnePingPerDmPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &ONE_PING_PER_DM_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        *ONE_PING_SETTINGS
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(OnePingSettings::from_ctx(ctx));
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.on_enable(ctx);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        *ONE_PING_SETTINGS
            .write()
            .unwrap_or_else(PoisonError::into_inner) = None;
        ONE_PING_TRACKER
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        KNOWN_DM_CHANNELS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        RECENT_MESSAGES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let Some(message_id) = json_u64(msg.get("id")) else {
            return false;
        };
        let Some(kind) = message_dm_kind(msg) else {
            return false;
        };
        let me = crate::plugins::api::current_user_id();
        let mentions_me = msg
            .get("mentions")
            .and_then(Value::as_array)
            .is_some_and(|arr| {
                arr.iter()
                    .any(|m| me.is_some() && json_u64(m.get("id")) == me)
            });
        let mentions_everyone = msg
            .get("mention_everyone")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut recent = RECENT_MESSAGES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let facts = recent.entry(message_id);
        facts.kind = Some(kind);
        facts.mentions_me = mentions_me;
        facts.mentions_everyone = mentions_everyone;
        false
    }

    fn on_gateway_event(&self, event: &str, data: &Value, _ctx: &PluginContext<'_>) {
        match event {
            "READY" => {
                if let Some(chs) = data.get("private_channels").and_then(Value::as_array) {
                    remember_dm_channels(chs);
                }
            }
            "READY_SUPPLEMENTAL" => {
                if let Some(chs) = data.get("lazy_private_channels").and_then(Value::as_array) {
                    remember_dm_channels(chs);
                }
            }
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
                let Some(id) = json_id(data.get("id")) else {
                    return;
                };
                if let Some(ch_type) = data.get("type").and_then(Value::as_u64) {
                    let mut known = KNOWN_DM_CHANNELS
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if let Some(kind) = dm_kind_from_channel_type(ch_type) {
                        known.insert(id, kind);
                    } else {
                        known.remove(&id);
                    }
                }
            }
            "CHANNEL_DELETE" => {
                if let Some(id) = json_id(data.get("id")) {
                    KNOWN_DM_CHANNELS
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&id);
                    one_ping_mark_read(&id);
                }
            }
            "MESSAGE_ACK" => {
                if let Some(ch) = json_id(data.get("channel_id")) {
                    one_ping_mark_read(&ch);
                }
            }
            _ => {}
        }
    }
}
