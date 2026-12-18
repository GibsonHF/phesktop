use std::sync::{LazyLock, Mutex, PoisonError, RwLock};

use serde_json::Value;

use crate::plugins::api::{NativePlugin, PluginContext, PluginSpec};

use super::narrator_format::{
    NarratorEvent, NarratorIdentity, VC_NARRATOR_SPEC, VcNarratorConfig,
    format_narrator_announcement,
};
use super::shared::{
    BoundedVoiceCache, MAX_VOICE_STATE_ENTRIES, json_id_str, lookup_channel_name,
    record_gateway_channel_names,
};

static VC_NARRATOR_STATE: LazyLock<RwLock<Option<VcNarratorConfig>>> =
    LazyLock::new(|| RwLock::new(None));

/// Returns the active `VcNarratorConfig` snapshot when the plugin is enabled.
#[allow(dead_code)]
pub fn active_vc_narrator_config() -> Option<VcNarratorConfig> {
    VC_NARRATOR_STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TrackedVoiceState {
    pub(super) channel_id: Option<String>,
    pub(super) self_mute: bool,
    pub(super) self_deaf: bool,
}

static NARRATOR_VOICE_STATES: LazyLock<Mutex<BoundedVoiceCache<TrackedVoiceState>>> =
    LazyLock::new(|| Mutex::new(BoundedVoiceCache::new(MAX_VOICE_STATE_ENTRIES)));

/// `(username, global_name)` of a user.
type UserName = (String, Option<String>);

/// Names of users seen in `READY.users`, guild members and voice states, for voice states
/// without a `member` object (DM and group calls).
static NARRATOR_USER_NAMES: LazyLock<Mutex<BoundedVoiceCache<UserName>>> =
    LazyLock::new(|| Mutex::new(BoundedVoiceCache::new(4 * MAX_VOICE_STATE_ENTRIES)));

/// Gateway session of this client per account (`READY.session_id`); a voice state of the own
/// account with another session belongs to another device.
static NARRATOR_OWN_SESSIONS: LazyLock<Mutex<BoundedVoiceCache<String>>> =
    LazyLock::new(|| Mutex::new(BoundedVoiceCache::new(8)));

fn remember_user_name(user: &Value) {
    let (Some(id), Some(username)) = (
        json_id_str(user.get("id")),
        user.get("username").and_then(Value::as_str),
    ) else {
        return;
    };
    let global = user
        .get("global_name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    NARRATOR_USER_NAMES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id, (username.to_owned(), global));
}

fn remember_user_names(event: &str, data: &Value) {
    let members = |list: Option<&Value>| {
        for m in list.and_then(Value::as_array).into_iter().flatten() {
            if let Some(user) = m.get("user") {
                remember_user_name(user);
            }
        }
    };
    match event {
        "READY" => {
            for user in data.get("users").and_then(Value::as_array).into_iter().flatten() {
                remember_user_name(user);
            }
        }
        "GUILD_CREATE" => members(data.get("members")),
        "VOICE_STATE_UPDATE" => {
            if let Some(user) = data.get("member").and_then(|m| m.get("user")) {
                remember_user_name(user);
            }
        }
        _ => {}
    }
}

fn ingest_guild_voice_states(guilds: Option<&Value>) {
    for g in guilds.and_then(Value::as_array).into_iter().flatten() {
        if let Some(states) = g.get("voice_states").and_then(Value::as_array) {
            ingest_voice_states(states);
        }
    }
}

fn ingest_voice_states(states: &[Value]) {
    let me = crate::plugins::api::current_user_id().map(|id| id.to_string());
    let own_session = me.as_deref().and_then(|me| {
        NARRATOR_OWN_SESSIONS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(me)
            .cloned()
    });
    let mut map = NARRATOR_VOICE_STATES
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    for vs in states {
        if let Some(uid) = json_id_str(vs.get("user_id")) {
            let other_device = me.as_deref() == Some(uid.as_str())
                && matches!(
                    (own_session.as_deref(), vs.get("session_id").and_then(Value::as_str)),
                    (Some(own), Some(session)) if own != session
                );
            map.insert(
                uid,
                TrackedVoiceState {
                    channel_id: json_id_str(vs.get("channel_id")).filter(|_| !other_device),
                    self_mute: vs.get("self_mute").and_then(Value::as_bool).unwrap_or(false),
                    self_deaf: vs.get("self_deaf").and_then(Value::as_bool).unwrap_or(false),
                },
            );
        }
    }
}

pub(super) fn classify_voice_state_transition(
    is_self: bool,
    prev: &TrackedVoiceState,
    next: &TrackedVoiceState,
    my_channel: Option<&str>,
) -> Option<NarratorEvent> {
    if is_self {
        return match (prev.channel_id.as_deref(), next.channel_id.as_deref()) {
            (None, Some(_)) => Some(NarratorEvent::Join),
            (Some(_), None) => Some(NarratorEvent::Leave),
            (Some(old), Some(new)) if old != new => Some(NarratorEvent::Move),
            (Some(_), Some(_)) => {
                if next.self_deaf != prev.self_deaf {
                    Some(if next.self_deaf {
                        NarratorEvent::Deafen
                    } else {
                        NarratorEvent::Undeafen
                    })
                } else if next.self_mute != prev.self_mute {
                    Some(if next.self_mute {
                        NarratorEvent::Mute
                    } else {
                        NarratorEvent::Unmute
                    })
                } else {
                    None
                }
            }
            (None, None) => None,
        };
    }

    let my_ch = my_channel?;
    if prev.channel_id == next.channel_id {
        return None;
    }
    match (prev.channel_id.as_deref(), next.channel_id.as_deref()) {
        (None, Some(c)) if c == my_ch => Some(NarratorEvent::Join),
        (Some(old), None) if old == my_ch => Some(NarratorEvent::Leave),
        (Some(old), Some(c)) if c == my_ch && old != my_ch => Some(NarratorEvent::Join),
        (Some(old), Some(c)) if old == my_ch && c != my_ch => Some(NarratorEvent::Leave),
        _ => None,
    }
}

#[cfg(test)]
pub(super) fn tracked_voice_state_for_test(uid: &str) -> Option<TrackedVoiceState> {
    NARRATOR_VOICE_STATES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(uid)
        .cloned()
}

pub(super) struct VcNarratorPlugin;

impl NativePlugin for VcNarratorPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &VC_NARRATOR_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let cfg = VcNarratorConfig::from_ctx(ctx);
        let mut st = VC_NARRATOR_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *st = Some(cfg);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let cfg = VcNarratorConfig::from_ctx(ctx);
        let mut st = VC_NARRATOR_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *st = Some(cfg);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            let mut st = VC_NARRATOR_STATE
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            *st = None;
        }
        NARRATOR_VOICE_STATES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        NARRATOR_USER_NAMES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        NARRATOR_OWN_SESSIONS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        crate::narrator::stop();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_gateway_event(&self, event: &str, data: &Value, _ctx: &PluginContext<'_>) {
        record_gateway_channel_names(event, data);
        remember_user_names(event, data);
        let self_id = crate::plugins::api::current_user_id().map(|id| id.to_string());
        match event {
            "READY" => {
                if let (Some(me), Some(session)) = (
                    self_id.clone(),
                    data.get("session_id").and_then(Value::as_str),
                ) {
                    NARRATOR_OWN_SESSIONS
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(me, session.to_owned());
                }
                ingest_guild_voice_states(data.get("guilds"));
                return;
            }
            "READY_SUPPLEMENTAL" => {
                ingest_guild_voice_states(data.get("guilds"));
                return;
            }
            "GUILD_CREATE" | "CALL_CREATE" | "VOICE_STATE_UPDATE_BATCH" => {
                if let Some(states) = data.get("voice_states").and_then(Value::as_array) {
                    ingest_voice_states(states);
                }
                return;
            }
            "VOICE_STATE_UPDATE" => {}
            _ => return,
        }
        let Some(cfg) = active_vc_narrator_config() else {
            return;
        };
        let Some(uid) = json_id_str(data.get("user_id")) else {
            return;
        };
        let is_self = self_id.as_deref() == Some(uid.as_str());
        let other_device = is_self && {
            let own = NARRATOR_OWN_SESSIONS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&uid)
                .cloned();
            match (own, data.get("session_id").and_then(Value::as_str)) {
                (Some(own), Some(session)) => own != session,
                _ => false,
            }
        };
        let next = TrackedVoiceState {
            // The own account in voice on another device is not this client's call.
            channel_id: json_id_str(data.get("channel_id")).filter(|_| !other_device),
            self_mute: data.get("self_mute").and_then(Value::as_bool).unwrap_or(false),
            self_deaf: data.get("self_deaf").and_then(Value::as_bool).unwrap_or(false),
        };

        let (prev, my_channel) = {
            let mut map = NARRATOR_VOICE_STATES
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let prev = map.get(&uid).cloned().unwrap_or_default();
            let my_ch = self_id
                .as_deref()
                .and_then(|me| map.get(me))
                .and_then(|s| s.channel_id.clone());
            map.insert(uid.clone(), next.clone());
            (prev, my_ch)
        };

        let Some(ev) = classify_voice_state_transition(is_self, &prev, &next, my_channel.as_deref())
        else {
            return;
        };

        let member = data.get("member");
        let user = member.and_then(|m| m.get("user"));
        let known = NARRATOR_USER_NAMES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&uid)
            .cloned();
        let username = user
            .and_then(|u| u.get("username"))
            .and_then(Value::as_str)
            .or(known.as_ref().map(|(name, _)| name.as_str()))
            .unwrap_or(if is_self { "You" } else { "Someone" });
        let display_name = user
            .and_then(|u| u.get("global_name"))
            .and_then(Value::as_str)
            .or(known.as_ref().and_then(|(_, global)| global.as_deref()));
        let nickname = member.and_then(|m| m.get("nick")).and_then(Value::as_str);
        let target_ch = match ev {
            NarratorEvent::Leave => prev.channel_id.as_deref().or(next.channel_id.as_deref()),
            _ => next.channel_id.as_deref().or(prev.channel_id.as_deref()),
        };
        let channel_name = target_ch
            .and_then(lookup_channel_name)
            .unwrap_or_else(|| "voice".to_owned());

        let identity = NarratorIdentity {
            username,
            display_name,
            nickname,
            channel_name: &channel_name,
            is_self,
        };
        if let Some(utt) = format_narrator_announcement(&cfg, ev, identity) {
            crate::narrator::speak(utt);
        }
    }
}
