use std::collections::{BTreeSet, HashMap};

use serde_json::{json, Value};

const ACKABLE_CHANNEL_TYPES: [u64; 5] = [0, 2, 5, 13, 15];
const MAX_TRACKED_CHANNELS: usize = 100_000;
pub(super) const ACK_BULK_CHUNK: usize = 100;

#[derive(Clone, Copy)]
struct TrackedChannel {
    guild_id: u64,
    last_message_id: u64,
}

#[derive(Default)]
pub(super) struct ReadAllState {
    ready: bool,
    guilds: BTreeSet<u64>,
    channels: HashMap<u64, TrackedChannel>,
    acked: HashMap<u64, u64>,
}

fn id_of(value: &Value, key: &str) -> Option<u64> {
    let id = value.get(key)?;
    id.as_str()
        .and_then(|raw| raw.parse().ok())
        .or_else(|| id.as_u64())
        .filter(|&id| id != 0)
}

fn first_id(value: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|key| id_of(value, key))
}

fn array_of<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn is_ackable(channel: &Value) -> bool {
    channel
        .get("type")
        .and_then(Value::as_u64)
        .is_some_and(|kind| ACKABLE_CHANNEL_TYPES.contains(&kind))
}

impl ReadAllState {
    pub(super) fn apply(&mut self, event: &str, data: &Value) {
        match event {
            "READY" => self.apply_ready(data),
            "GUILD_CREATE" => {
                if let Some(guild_id) = id_of(data, "id") {
                    self.guilds.insert(guild_id);
                    self.track_guild_channels(guild_id, data);
                }
            }
            "GUILD_DELETE" => {
                if data.get("unavailable").and_then(Value::as_bool) != Some(true) {
                    if let Some(guild_id) = id_of(data, "id") {
                        self.guilds.remove(&guild_id);
                        self.channels
                            .retain(|_, channel| channel.guild_id != guild_id);
                    }
                }
            }
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
                if let Some(guild_id) = id_of(data, "guild_id") {
                    self.track_channel(guild_id, data);
                }
            }
            "CHANNEL_DELETE" => {
                if let Some(id) = id_of(data, "id") {
                    self.channels.remove(&id);
                    self.acked.remove(&id);
                }
            }
            "MESSAGE_CREATE" => {
                if let (Some(channel_id), Some(message_id)) =
                    (id_of(data, "channel_id"), id_of(data, "id"))
                {
                    self.raise_last_message(channel_id, message_id);
                }
            }
            "MESSAGE_ACK" => {
                if let (Some(channel_id), Some(message_id)) =
                    (id_of(data, "channel_id"), id_of(data, "message_id"))
                {
                    self.acked.insert(channel_id, message_id);
                }
            }
            "CHANNEL_UNREAD_UPDATE" => {
                for update in array_of(data, "channel_unread_updates") {
                    if let (Some(channel_id), Some(message_id)) =
                        (id_of(update, "id"), id_of(update, "last_message_id"))
                    {
                        self.raise_last_message(channel_id, message_id);
                    }
                }
            }
            _ => {}
        }
    }

    fn apply_ready(&mut self, data: &Value) {
        self.channels.clear();
        self.acked.clear();
        self.guilds.clear();
        self.ready = true;
        for guild in array_of(data, "guilds") {
            if let Some(guild_id) = id_of(guild, "id") {
                self.guilds.insert(guild_id);
                self.track_guild_channels(guild_id, guild);
            }
        }
        let read_state = data.get("read_state");
        let entries = match read_state {
            Some(Value::Array(entries)) => entries.as_slice(),
            Some(state) => array_of(state, "entries"),
            None => &[],
        };
        for entry in entries {
            let kind = entry.get("read_state_type").and_then(Value::as_u64);
            if kind.is_some_and(|kind| kind != 0) {
                continue;
            }
            if let (Some(channel_id), Some(message_id)) = (
                first_id(entry, &["id", "channel_id"]),
                first_id(entry, &["last_message_id", "last_acked_id"]),
            ) {
                self.acked.insert(channel_id, message_id);
            }
        }
    }

    fn track_guild_channels(&mut self, guild_id: u64, guild: &Value) {
        for channel in array_of(guild, "channels") {
            self.track_channel(guild_id, channel);
        }
    }

    fn track_channel(&mut self, guild_id: u64, channel: &Value) {
        let Some(id) = id_of(channel, "id") else {
            return;
        };
        if !is_ackable(channel) {
            return;
        }
        let last_message_id = id_of(channel, "last_message_id").unwrap_or(0);
        if let Some(tracked) = self.channels.get_mut(&id) {
            tracked.last_message_id = tracked.last_message_id.max(last_message_id);
            return;
        }
        if self.channels.len() >= MAX_TRACKED_CHANNELS {
            return;
        }
        self.channels.insert(
            id,
            TrackedChannel {
                guild_id,
                last_message_id,
            },
        );
    }

    fn raise_last_message(&mut self, channel_id: u64, message_id: u64) {
        if let Some(tracked) = self.channels.get_mut(&channel_id) {
            tracked.last_message_id = tracked.last_message_id.max(message_id);
        }
    }

    pub(super) fn is_ready(&self) -> bool {
        self.ready
    }

    pub(super) fn guild_ids(&self) -> Vec<u64> {
        self.guilds.iter().copied().collect()
    }

    pub(super) fn tracked_channels(&self) -> usize {
        self.channels.len()
    }

    pub(super) fn unread(&self) -> Vec<(u64, u64)> {
        let mut unread: Vec<(u64, u64)> = self
            .channels
            .iter()
            .filter_map(|(&channel_id, channel)| {
                let acked = *self.acked.get(&channel_id)?;
                (channel.last_message_id > acked).then_some((channel_id, channel.last_message_id))
            })
            .collect();
        unread.sort_unstable();
        unread
    }

    pub(super) fn mark_acked(&mut self, entries: &[(u64, u64)]) {
        for &(channel_id, message_id) in entries {
            self.acked.insert(channel_id, message_id);
        }
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

pub(super) fn ack_bulk_body(entries: &[(u64, u64)]) -> Value {
    let read_states: Vec<Value> = entries
        .iter()
        .map(|(channel_id, message_id)| {
            json!({
                "channel_id": channel_id.to_string(),
                "message_id": message_id.to_string(),
                "read_state_type": 0,
            })
        })
        .collect();
    json!({ "read_states": read_states })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{ack_bulk_body, ReadAllState, ACK_BULK_CHUNK};

    fn channel_json(id: &str, last_message_id: &str) -> serde_json::Value {
        json!({"id": id, "type": 0, "last_message_id": last_message_id})
    }

    fn ready_state() -> ReadAllState {
        let mut state = ReadAllState::default();
        state.apply(
            "READY",
            &json!({
                "guilds": [{
                    "id": "10",
                    "channels": [
                        {"id": "1", "type": 0, "last_message_id": "100"},
                        {"id": "2", "type": 4, "last_message_id": "200"},
                        {"id": "3", "type": 2, "last_message_id": "300"},
                        {"id": "4", "type": 0, "last_message_id": null},
                        {"id": "5", "type": 5, "last_message_id": "500"}
                    ]
                }],
                "read_state": {"entries": [
                    {"id": "1", "last_message_id": "90"},
                    {"id": "2", "last_message_id": "10"},
                    {"id": "3", "last_message_id": "300"},
                    {"id": "5", "last_message_id": "400", "read_state_type": 0},
                    {"id": "6", "last_message_id": "1", "read_state_type": 1}
                ]}
            }),
        );
        state
    }

    #[test]
    fn ready_collects_unread_ackable_channels() {
        let state = ready_state();
        assert!(state.is_ready());
        assert_eq!(state.tracked_channels(), 4);
        assert_eq!(state.unread(), vec![(1, 100), (5, 500)]);
    }

    #[test]
    fn read_state_array_form_is_accepted() {
        let mut state = ReadAllState::default();
        state.apply(
            "READY",
            &json!({
                "guilds": [{"id": "10", "channels": [{"id": "1", "type": 0, "last_message_id": "100"}]}],
                "read_state": [{"id": "1", "last_message_id": "5"}]
            }),
        );
        assert_eq!(state.unread(), vec![(1, 100)]);
    }

    #[test]
    fn channels_without_a_read_state_are_not_unread() {
        let mut state = ReadAllState::default();
        state.apply(
            "READY",
            &json!({"guilds": [{"id": "10", "channels": [{"id": "1", "type": 0, "last_message_id": "100"}]}]}),
        );
        assert!(state.unread().is_empty());
    }

    #[test]
    fn message_create_and_ack_move_the_unread_edge() {
        let mut state = ready_state();
        state.apply("MESSAGE_CREATE", &json!({"id": "310", "channel_id": "3"}));
        assert!(state.unread().contains(&(3, 310)));
        state.apply(
            "MESSAGE_ACK",
            &json!({"channel_id": "3", "message_id": "310"}),
        );
        assert!(!state.unread().iter().any(|&(channel, _)| channel == 3));
        state.apply(
            "MESSAGE_ACK",
            &json!({"channel_id": "1", "message_id": "100"}),
        );
        assert_eq!(state.unread(), vec![(5, 500)]);
    }

    #[test]
    fn messages_in_untracked_channels_are_ignored() {
        let mut state = ready_state();
        state.apply("MESSAGE_CREATE", &json!({"id": "900", "channel_id": "2"}));
        state.apply("MESSAGE_CREATE", &json!({"id": "900", "channel_id": "77"}));
        assert_eq!(state.tracked_channels(), 4);
        assert_eq!(state.unread(), vec![(1, 100), (5, 500)]);
    }

    #[test]
    fn unread_updates_raise_the_last_message() {
        let mut state = ready_state();
        state.apply(
            "CHANNEL_UNREAD_UPDATE",
            &json!({"guild_id": "10", "channel_unread_updates": [{"id": "3", "last_message_id": "350"}]}),
        );
        assert!(state.unread().contains(&(3, 350)));
    }

    #[test]
    fn guild_and_channel_lifecycle_events_update_tracking() {
        let mut state = ready_state();
        state.apply(
            "GUILD_CREATE",
            &json!({"id": "20", "channels": [{"id": "7", "type": 15, "last_message_id": "70"}]}),
        );
        assert_eq!(state.tracked_channels(), 5);
        state.apply(
            "MESSAGE_ACK",
            &json!({"channel_id": "7", "message_id": "1"}),
        );
        assert!(state.unread().contains(&(7, 70)));
        state.apply("CHANNEL_DELETE", &json!({"id": "7", "guild_id": "20"}));
        assert_eq!(state.tracked_channels(), 4);
        state.apply("GUILD_DELETE", &json!({"id": "10"}));
        assert_eq!(state.tracked_channels(), 0);
        assert!(state.unread().is_empty());
    }

    #[test]
    fn unavailable_guilds_keep_their_channels() {
        let mut state = ready_state();
        state.apply("GUILD_DELETE", &json!({"id": "10", "unavailable": true}));
        assert_eq!(state.tracked_channels(), 4);
    }

    #[test]
    fn mark_acked_clears_sent_channels() {
        let mut state = ready_state();
        let unread = state.unread();
        state.mark_acked(&unread);
        assert!(state.unread().is_empty());
    }

    #[test]
    fn reset_forgets_everything() {
        let mut state = ready_state();
        state.reset();
        assert!(!state.is_ready());
        assert_eq!(state.tracked_channels(), 0);
    }

    #[test]
    fn body_uses_string_ids_and_channel_read_state_type() {
        let body = ack_bulk_body(&[(1, 100), (5, 500)]);
        assert_eq!(body["read_states"][0]["channel_id"], "1");
        assert_eq!(body["read_states"][1]["message_id"], "500");
        assert_eq!(body["read_states"][1]["read_state_type"], 0);
        assert_eq!(body["read_states"].as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn large_unread_sets_split_into_chunks() {
        let entries: Vec<(u64, u64)> = (1..=250).map(|id| (id, id + 1)).collect();
        let sizes: Vec<usize> = entries.chunks(ACK_BULK_CHUNK).map(<[_]>::len).collect();
        assert_eq!(sizes, vec![100, 100, 50]);
    }

    #[test]
    fn read_state_entries_keyed_by_channel_id_are_accepted() {
        let mut state = ReadAllState::default();
        state.apply(
            "READY",
            &json!({
                "guilds": [{"id": "10", "channels": [channel_json("1", "100"), channel_json("2", "200")]}],
                "read_state": {"entries": [
                    {"channel_id": "1", "last_acked_id": "5"},
                    {"channel_id": "2", "last_message_id": "200"}
                ]}
            }),
        );
        assert_eq!(state.unread(), vec![(1, 100)]);
    }

    #[test]
    fn guilds_arriving_after_ready_are_tracked() {
        let mut state = ReadAllState::default();
        state.apply(
            "READY",
            &json!({
                "guilds": [{"id": "10", "unavailable": true}, {"id": "11"}],
                "read_state": [{"id": "1", "last_message_id": "5"}, {"id": "2", "last_message_id": "7"}]
            }),
        );
        assert_eq!(state.tracked_channels(), 0);
        state.apply(
            "GUILD_CREATE",
            &json!({"id": "10", "channels": [channel_json("1", "100")]}),
        );
        state.apply(
            "GUILD_CREATE",
            &json!({"id": "11", "channels": [channel_json("2", "7")]}),
        );
        assert_eq!(state.tracked_channels(), 2);
        assert_eq!(state.unread(), vec![(1, 100)]);
    }

    #[test]
    fn guild_ids_follow_ready_create_and_delete() {
        let mut state = ReadAllState::default();
        state.apply("READY", &json!({"guilds": [{"id": "20"}, {"id": "10"}]}));
        assert_eq!(state.guild_ids(), vec![10, 20]);
        state.apply("GUILD_CREATE", &json!({"id": "30"}));
        state.apply("GUILD_DELETE", &json!({"id": "10"}));
        state.apply("GUILD_DELETE", &json!({"id": "20", "unavailable": true}));
        assert_eq!(state.guild_ids(), vec![20, 30]);
        state.apply("READY", &json!({"guilds": [{"id": "40"}]}));
        assert_eq!(state.guild_ids(), vec![40]);
    }
}
