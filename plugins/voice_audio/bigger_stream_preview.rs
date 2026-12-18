use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use phencord_common::PhencordConfig;
use serde_json::Value;

use crate::plugins::api::actions::{self, Method, ToastKind};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, Ui, UiAction, UiNode, UiTarget,
};

const BIGGER_STREAM_PREVIEW_SPEC: PluginSpec = PluginSpec {
    id: "biggerStreamPreview",
    name: "BiggerStreamPreview",
    description: "This plugin allows you to enlarge stream previews",
    authors: &["GibsonHF"],
    tags: &["Media", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::UI.0 | HookCaps::GATEWAY.0),
    settings: &[],
};

const VOICE_USER_ROW: UiTarget = UiTarget::Id("voice-user-name-box");
const KEY_VIEW_PREVIEW: u32 = 1;
const PREVIEW_SIZE: f32 = 512.0;
const MAX_TRACKED_STREAMS: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StreamKey {
    guild_id: Option<u64>,
    channel_id: u64,
    owner_id: u64,
}

impl StreamKey {
    fn parse(raw: &str) -> Option<Self> {
        let parts = raw
            .split(':')
            .map(|part| part.parse::<u64>().ok().filter(|&id| id != 0))
            .collect::<Vec<_>>();
        let mut kind = raw.split(':');
        match (kind.next()?, parts.as_slice()) {
            ("guild", [_, Some(guild_id), Some(channel_id), Some(owner_id)]) => Some(Self {
                guild_id: Some(*guild_id),
                channel_id: *channel_id,
                owner_id: *owner_id,
            }),
            ("call", [_, Some(channel_id), Some(owner_id)]) => Some(Self {
                guild_id: None,
                channel_id: *channel_id,
                owner_id: *owner_id,
            }),
            _ => None,
        }
    }

    fn preview_path(&self) -> String {
        match self.guild_id {
            Some(guild_id) => format!(
                "/streams/guild:{guild_id}:{}:{}/preview",
                self.channel_id, self.owner_id
            ),
            None => format!(
                "/streams/call:{}:{}/preview",
                self.channel_id, self.owner_id
            ),
        }
    }
}

#[derive(Default)]
struct StreamTracker {
    streams: HashMap<u64, StreamKey>,
}

impl StreamTracker {
    fn insert(&mut self, key: StreamKey) -> bool {
        if self.streams.len() >= MAX_TRACKED_STREAMS && !self.streams.contains_key(&key.owner_id) {
            return false;
        }
        self.streams.insert(key.owner_id, key) != Some(key)
    }

    fn note_voice_state(&mut self, state: &Value, guild_hint: Option<u64>) -> bool {
        let Some(user_id) = id_of(state.get("user_id")) else {
            return false;
        };
        let Some(channel_id) = id_of(state.get("channel_id")) else {
            return self.streams.remove(&user_id).is_some();
        };
        match state.get("self_stream").and_then(Value::as_bool) {
            Some(true) => self.insert(StreamKey {
                guild_id: id_of(state.get("guild_id")).or(guild_hint),
                channel_id,
                owner_id: user_id,
            }),
            Some(false) => self.streams.remove(&user_id).is_some(),
            None => {
                let moved = self
                    .streams
                    .get(&user_id)
                    .is_some_and(|key| key.channel_id != channel_id);
                moved && self.streams.remove(&user_id).is_some()
            }
        }
    }

    fn note_voice_states(&mut self, data: &Value, guild_hint: Option<u64>) -> bool {
        let mut changed = false;
        for state in data
            .get("voice_states")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            changed |= self.note_voice_state(state, guild_hint);
        }
        changed
    }

    fn note_event(&mut self, event: &str, data: &Value) -> bool {
        match event {
            "VOICE_STATE_UPDATE" => self.note_voice_state(data, None),
            "VOICE_STATE_UPDATE_BATCH" => self.note_voice_states(data, None),
            "GUILD_CREATE" => self.note_voice_states(data, id_of(data.get("id"))),
            "READY_SUPPLEMENTAL" => {
                let mut changed = false;
                for guild in data
                    .get("guilds")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    changed |= self.note_voice_states(guild, id_of(guild.get("id")));
                }
                changed
            }
            "STREAM_CREATE" => stream_key_of(data).is_some_and(|key| self.insert(key)),
            "STREAM_DELETE" => {
                stream_key_of(data).is_some_and(|key| self.streams.remove(&key.owner_id).is_some())
            }
            _ => false,
        }
    }
}

static STREAMS: Mutex<Option<StreamTracker>> = Mutex::new(None);

fn with_streams<R>(f: impl FnOnce(&mut StreamTracker) -> R) -> R {
    let mut guard = STREAMS.lock().unwrap_or_else(PoisonError::into_inner);
    f(guard.get_or_insert_with(StreamTracker::default))
}

fn id_of(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|&id| id != 0)
}

fn stream_key_of(data: &Value) -> Option<StreamKey> {
    StreamKey::parse(data.get("stream_key")?.as_str()?)
}

fn show_preview(response: Option<Value>) {
    let url = response
        .as_ref()
        .and_then(|body| body.get("url"))
        .and_then(Value::as_str)
        .filter(|url| url.starts_with("https://"));
    let Some(url) = url else {
        actions::toast("No stream preview available yet", ToastKind::Error);
        return;
    };
    let config = PhencordConfig::default();
    PluginContext::new(&BIGGER_STREAM_PREVIEW_SPEC, &config)
        .open_modal("Stream Preview", Ui::image(url, PREVIEW_SIZE));
}

pub(super) struct BiggerStreamPreviewPlugin;

impl NativePlugin for BiggerStreamPreviewPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &BIGGER_STREAM_PREVIEW_SPEC
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        with_streams(|tracker| tracker.streams.clear());
    }

    fn on_gateway_event(&self, event: &str, data: &Value, ctx: &PluginContext<'_>) {
        if with_streams(|tracker| tracker.note_event(event, data)) {
            ctx.refresh_ui();
        }
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        std::slice::from_ref(&VOICE_USER_ROW)
    }

    fn on_ui(&self, node: &mut UiNode<'_>, _ctx: &PluginContext<'_>) {
        let Some(user_id) = node.id_number() else {
            return;
        };
        if with_streams(|tracker| tracker.streams.contains_key(&user_id)) {
            node.push(&Ui::icon_button(
                "Screenshare",
                "View Stream Preview",
                UiAction::new(KEY_VIEW_PREVIEW, user_id),
            ));
        }
    }

    fn on_ui_action(&self, action: UiAction, _ctx: &PluginContext<'_>) {
        if action.key != KEY_VIEW_PREVIEW {
            return;
        }
        let Some(key) = with_streams(|tracker| tracker.streams.get(&action.arg).copied()) else {
            actions::toast("This user is no longer streaming", ToastKind::Error);
            return;
        };
        if !actions::rest_json(Method::Get, &key.preview_path(), None, show_preview) {
            actions::toast("Could not reach Discord right now", ToastKind::Error);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn stream_keys_parse_and_build_preview_paths() {
        let guild = StreamKey::parse("guild:11:22:33").expect("guild key");
        assert_eq!(guild.preview_path(), "/streams/guild:11:22:33/preview");
        let call = StreamKey::parse("call:22:33").expect("call key");
        assert_eq!(call.guild_id, None);
        assert_eq!(call.preview_path(), "/streams/call:22:33/preview");
    }

    #[test]
    fn malformed_stream_keys_are_rejected() {
        for raw in [
            "",
            "guild:11:22",
            "call:22:33:44",
            "guild:11:22:x",
            "guild:11:22:0",
            "user:11:22:33",
            "guild:11:22:33/../..",
        ] {
            assert_eq!(StreamKey::parse(raw), None, "{raw}");
        }
    }

    #[test]
    fn self_stream_voice_states_are_tracked() {
        let mut tracker = StreamTracker::default();
        let live = json!({
            "user_id": "33", "guild_id": "11", "channel_id": "22", "self_stream": true
        });
        assert!(tracker.note_event("VOICE_STATE_UPDATE", &live));
        assert!(!tracker.note_event("VOICE_STATE_UPDATE", &live));
        assert_eq!(
            tracker
                .streams
                .get(&33)
                .map(StreamKey::preview_path)
                .as_deref(),
            Some("/streams/guild:11:22:33/preview")
        );
        let stopped = json!({
            "user_id": "33", "guild_id": "11", "channel_id": "22", "self_stream": false
        });
        assert!(tracker.note_event("VOICE_STATE_UPDATE", &stopped));
        assert!(tracker.streams.is_empty());
    }

    #[test]
    fn leaving_or_moving_channels_ends_the_stream_entry() {
        let mut tracker = StreamTracker::default();
        tracker.note_event("STREAM_CREATE", &json!({ "stream_key": "guild:11:22:33" }));
        let muted_in_place = json!({ "user_id": "33", "guild_id": "11", "channel_id": "22" });
        assert!(!tracker.note_event("VOICE_STATE_UPDATE", &muted_in_place));
        assert!(tracker.streams.contains_key(&33));
        let moved = json!({ "user_id": "33", "guild_id": "11", "channel_id": "44" });
        assert!(tracker.note_event("VOICE_STATE_UPDATE", &moved));
        tracker.note_event("STREAM_CREATE", &json!({ "stream_key": "call:55:33" }));
        let left = json!({ "user_id": "33", "channel_id": null });
        assert!(tracker.note_event("VOICE_STATE_UPDATE", &left));
        assert!(tracker.streams.is_empty());
    }

    #[test]
    fn stream_events_and_bulk_states_feed_the_tracker() {
        let mut tracker = StreamTracker::default();
        assert!(tracker.note_event("STREAM_CREATE", &json!({ "stream_key": "guild:11:22:33" })));
        assert!(tracker.note_event("STREAM_DELETE", &json!({ "stream_key": "guild:11:22:33" })));
        assert!(!tracker.note_event("STREAM_DELETE", &json!({ "stream_key": "guild:11:22:33" })));

        let supplemental = json!({
            "guilds": [{
                "id": "11",
                "voice_states": [
                    { "user_id": "33", "channel_id": "22", "self_stream": true },
                    { "user_id": "34", "channel_id": "22" }
                ]
            }]
        });
        assert!(tracker.note_event("READY_SUPPLEMENTAL", &supplemental));
        assert_eq!(tracker.streams.len(), 1);
        assert_eq!(tracker.streams[&33].guild_id, Some(11));

        let guild_create = json!({
            "id": "12",
            "voice_states": [{ "user_id": "35", "channel_id": "23", "self_stream": true }]
        });
        assert!(tracker.note_event("GUILD_CREATE", &guild_create));
        assert_eq!(tracker.streams[&35].guild_id, Some(12));
    }

    #[test]
    fn tracker_stops_growing_at_the_cap() {
        let mut tracker = StreamTracker::default();
        for owner_id in 1..=MAX_TRACKED_STREAMS as u64 {
            assert!(tracker.insert(StreamKey {
                guild_id: None,
                channel_id: 1,
                owner_id,
            }));
        }
        assert!(!tracker.insert(StreamKey {
            guild_id: None,
            channel_id: 1,
            owner_id: MAX_TRACKED_STREAMS as u64 + 1,
        }));
        assert_eq!(tracker.streams.len(), MAX_TRACKED_STREAMS);
    }

    #[test]
    fn plugin_declares_ui_and_gateway_hooks() {
        let plugin = BiggerStreamPreviewPlugin;
        let caps = plugin.spec().capabilities;
        assert!(caps.contains(HookCaps::UI) && caps.contains(HookCaps::GATEWAY));
        assert_eq!(plugin.ui_targets(), &[VOICE_USER_ROW]);
    }
}
