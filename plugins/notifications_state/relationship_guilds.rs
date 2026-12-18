use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde_json::Value;

pub(super) const GUILD_SETTLE_WINDOW: Duration = Duration::from_secs(60);

pub(super) struct ReadyGuilds {
    pub(super) known: BTreeMap<String, String>,
    pub(super) pending: BTreeSet<String>,
}

pub(super) fn value_id(value: &Value) -> Option<String> {
    match value {
        Value::String(raw) => Some(raw.trim().to_owned()).filter(|raw| !raw.is_empty()),
        Value::Number(number) => number.as_u64().map(|id| id.to_string()),
        Value::Object(_) => value.get("id").and_then(value_id),
        _ => None,
    }
}

pub(super) fn guild_name(guild: &Value) -> Option<String> {
    guild
        .get("properties")
        .and_then(|properties| properties.get("name"))
        .and_then(Value::as_str)
        .or_else(|| guild.get("name").and_then(Value::as_str))
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
}

pub(super) fn resolved_name(previous: Option<&String>, id: &str, name: Option<String>) -> String {
    name.or_else(|| previous.cloned())
        .unwrap_or_else(|| id.to_owned())
}

pub(super) fn ready_guilds(
    data: &Value,
    previous: Option<&BTreeMap<String, String>>,
) -> ReadyGuilds {
    let listed = data
        .get("guilds")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut complete = !listed.is_empty();
    let mut known = BTreeMap::new();
    for guild in listed {
        let Some(id) = value_id(guild) else {
            continue;
        };
        let name = guild_name(guild);
        let unavailable = guild.get("unavailable").and_then(Value::as_bool) == Some(true);
        complete &= name.is_some() && !unavailable;
        let name = resolved_name(previous.and_then(|guilds| guilds.get(&id)), &id, name);
        known.insert(id, name);
    }
    let stubs = data
        .get("unavailable_guilds")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for stub in stubs {
        complete = false;
        if let Some(id) = value_id(stub) {
            let name = resolved_name(previous.and_then(|guilds| guilds.get(&id)), &id, None);
            known.entry(id).or_insert(name);
        }
    }
    let mut pending = BTreeSet::new();
    if let Some(previous) = previous.filter(|_| !complete) {
        for (id, name) in previous {
            if !known.contains_key(id) {
                pending.insert(id.clone());
                known.insert(id.clone(), name.clone());
            }
        }
    }
    ReadyGuilds { known, pending }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::{guild_name, ready_guilds, resolved_name, value_id};

    fn previous() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("1".to_owned(), "Rust".to_owned()),
            ("2".to_owned(), "Go".to_owned()),
        ])
    }

    #[test]
    fn names_come_from_properties_or_top_level() {
        assert_eq!(
            guild_name(&json!({"properties": {"name": "A"}})).as_deref(),
            Some("A")
        );
        assert_eq!(guild_name(&json!({"name": "B"})).as_deref(), Some("B"));
        assert_eq!(guild_name(&json!({"id": "1", "name": "  "})), None);
    }

    #[test]
    fn ids_are_read_from_strings_numbers_and_objects() {
        assert_eq!(value_id(&json!("12")).as_deref(), Some("12"));
        assert_eq!(value_id(&json!(12)).as_deref(), Some("12"));
        assert_eq!(value_id(&json!({"id": "12"})).as_deref(), Some("12"));
        assert_eq!(value_id(&json!({"name": "x"})), None);
    }

    #[test]
    fn known_name_survives_a_nameless_guild() {
        let previous = BTreeMap::from([("1".to_owned(), "Rust".to_owned())]);
        assert_eq!(resolved_name(previous.get("1"), "1", None), "Rust");
        assert_eq!(resolved_name(None, "1", None), "1");
        assert_eq!(
            resolved_name(previous.get("1"), "1", Some("New".to_owned())),
            "New"
        );
    }

    #[test]
    fn complete_named_list_has_nothing_pending() {
        let ready = ready_guilds(
            &json!({"guilds": [{"id": "1", "properties": {"name": "Rust"}}]}),
            Some(&previous()),
        );
        assert!(ready.pending.is_empty());
        assert_eq!(ready.known.len(), 1);
    }

    #[test]
    fn nameless_list_keeps_missing_guilds_pending() {
        let ready = ready_guilds(&json!({"guilds": [{"id": "1"}]}), Some(&previous()));
        assert_eq!(ready.known["1"], "Rust");
        assert_eq!(ready.known["2"], "Go");
        assert!(ready.pending.contains("2"));
        assert!(!ready.pending.contains("1"));
    }

    #[test]
    fn empty_list_keeps_everything_pending() {
        let ready = ready_guilds(&json!({"guilds": []}), Some(&previous()));
        assert_eq!(ready.pending.len(), 2);
        assert_eq!(ready.known.len(), 2);
    }

    #[test]
    fn unavailable_guilds_count_as_present() {
        let ready = ready_guilds(
            &json!({
                "guilds": [{"id": "1", "unavailable": true}],
                "unavailable_guilds": ["2", {"id": "3"}]
            }),
            Some(&previous()),
        );
        assert!(ready.pending.is_empty());
        assert_eq!(ready.known["2"], "Go");
        assert_eq!(ready.known["3"], "3");
    }

    #[test]
    fn first_ready_has_no_pending() {
        let ready = ready_guilds(&json!({"guilds": [{"id": "1"}]}), None);
        assert!(ready.pending.is_empty());
        assert_eq!(ready.known["1"], "1");
    }
}
