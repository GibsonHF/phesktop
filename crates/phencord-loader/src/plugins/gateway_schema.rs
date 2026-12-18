use std::collections::BTreeSet;
use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::Value;

const LOGGED_EVENTS: [&str; 3] = ["READY", "READY_SUPPLEMENTAL", "GUILD_CREATE"];
const MAX_KEYS: usize = 48;

static LOGGED: LazyLock<Mutex<BTreeSet<&'static str>>> =
    LazyLock::new(|| Mutex::new(BTreeSet::new()));

pub(super) fn log_first_schema(event: &str, data: &Value) {
    let Some(&name) = LOGGED_EVENTS.iter().find(|&&logged| logged == event) else {
        return;
    };
    let first = LOGGED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(name);
    if first {
        log::info!("gateway schema {event}: {}", describe(event, data));
    }
}

fn keys_of(value: &Value) -> String {
    let Some(map) = value.as_object() else {
        return String::new();
    };
    let mut keys: Vec<&str> = map.keys().map(String::as_str).take(MAX_KEYS).collect();
    keys.sort_unstable();
    keys.join(",")
}

fn union_keys<'a>(values: impl Iterator<Item = &'a Value>) -> String {
    let keys: BTreeSet<&str> = values
        .filter_map(Value::as_object)
        .flat_map(|map| map.keys().map(String::as_str))
        .collect();
    keys.into_iter()
        .take(MAX_KEYS)
        .collect::<Vec<_>>()
        .join(",")
}

fn shape(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(_) => "bool".to_owned(),
        Value::Number(_) => "number".to_owned(),
        Value::String(_) => "string".to_owned(),
        Value::Array(items) => format!("array[{}]", items.len()),
        Value::Object(map) => format!("object[{}]{{{}}}", map.len(), keys_of(value)),
    }
}

fn describe_guilds(guilds: &[Value]) -> String {
    let unavailable = guilds
        .iter()
        .filter(|guild| guild.get("unavailable").and_then(Value::as_bool) == Some(true))
        .count();
    format!(
        "count={} unavailable={unavailable} {}",
        guilds.len(),
        describe_guild_fields(guilds)
    )
}

fn describe_guild_fields(guilds: &[Value]) -> String {
    let channel_lists: Vec<&Vec<Value>> = guilds
        .iter()
        .filter_map(|guild| guild.get("channels").and_then(Value::as_array))
        .collect();
    let channels: usize = channel_lists.iter().map(|list| list.len()).sum();
    let first_channel = channel_lists
        .iter()
        .find_map(|list| list.first())
        .map(keys_of)
        .unwrap_or_default();
    format!(
        "keys=[{}] with_channels={} channels={channels} channel_keys=[{first_channel}]",
        union_keys(guilds.iter()),
        channel_lists.len()
    )
}

fn describe_read_state(read_state: &Value) -> String {
    let entries = match read_state {
        Value::Array(entries) => Some(entries),
        _ => read_state.get("entries").and_then(Value::as_array),
    };
    let entry_info = entries.map_or_else(String::new, |entries| {
        format!(
            " entries={} entry_keys=[{}]",
            entries.len(),
            union_keys(entries.iter().take(8))
        )
    });
    format!("{}{entry_info}", shape(read_state))
}

pub(super) fn describe(event: &str, data: &Value) -> String {
    if event == "GUILD_CREATE" {
        let unavailable = data.get("unavailable").and_then(Value::as_bool) == Some(true);
        return format!(
            "unavailable={unavailable} {} fields=[{}]",
            describe_guild_fields(std::slice::from_ref(data)),
            data.as_object()
                .map(|map| {
                    let mut fields: Vec<String> = map
                        .iter()
                        .take(MAX_KEYS)
                        .map(|(key, value)| format!("{key}:{}", shape(value)))
                        .collect();
                    fields.sort_unstable();
                    fields.join(" ")
                })
                .unwrap_or_default()
        );
    }
    let Some(map) = data.as_object() else {
        return shape(data);
    };
    let mut fields: Vec<String> = Vec::new();
    for (key, value) in map.iter().take(MAX_KEYS) {
        let detail = match (key.as_str(), value) {
            ("guilds", Value::Array(guilds)) => {
                format!("{} {}", shape(value), describe_guilds(guilds))
            }
            ("read_state", _) => describe_read_state(value),
            _ => shape(value),
        };
        fields.push(format!("{key}:{detail}"));
    }
    fields.sort_unstable();
    fields.join(" | ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::describe;

    #[test]
    fn ready_description_lists_shapes_without_values() {
        let text = describe(
            "READY",
            &json!({
                "user": {"id": "999", "username": "secret-name"},
                "guilds": [
                    {"id": "1", "channels": [{"id": "5", "type": 0}]},
                    {"id": "2", "unavailable": true}
                ],
                "read_state": {"entries": [{"id": "5", "last_message_id": "7"}]},
                "merged_members": [[{"user_id": "3"}]]
            }),
        );
        assert!(text.contains("guilds:array[2] count=2 unavailable=1"));
        assert!(text.contains("with_channels=1 channels=1 channel_keys=[id,type]"));
        assert!(text
            .contains("read_state:object[1]{entries} entries=1 entry_keys=[id,last_message_id]"));
        assert!(text.contains("merged_members:array[1]"));
        assert!(text.contains("user:object[2]{id,username}"));
        assert!(!text.contains("secret-name"));
        assert!(!text.contains("999"));
    }

    #[test]
    fn read_state_array_is_described() {
        let text = describe(
            "READY",
            &json!({"read_state": [{"channel_id": "1", "last_acked_id": "2"}]}),
        );
        assert!(
            text.contains("read_state:array[1] entries=1 entry_keys=[channel_id,last_acked_id]")
        );
    }

    #[test]
    fn guild_create_reports_channels_and_field_shapes() {
        let text = describe(
            "GUILD_CREATE",
            &json!({"id": "1", "properties": {"name": "x"}, "channels": [{"id": "2", "type": 0}]}),
        );
        assert!(text.contains("unavailable=false"));
        assert!(text.contains("channels=1 channel_keys=[id,type]"));
        assert!(text.contains("properties:object[1]{name}"));
        assert!(text.contains("channels:array[1]"));
    }
}
