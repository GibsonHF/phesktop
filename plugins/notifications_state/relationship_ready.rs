use std::collections::HashMap;

use serde_json::Value;

use super::relationship_names::{group_name, id_str, rel_name, user_name};
use super::relationship_notifier_diff::RelationshipSnapshot;

fn listed(data: &Value, key: &str) -> Option<Vec<Value>> {
    data.get(key)
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .cloned()
}

fn known_name(name: String, id: &str, previous: Option<&String>) -> String {
    match previous {
        Some(old) if name == id => old.clone(),
        _ => name,
    }
}

pub(super) fn ready_snapshot(
    data: &Value,
    previous: Option<&RelationshipSnapshot>,
) -> RelationshipSnapshot {
    let mut snap = RelationshipSnapshot::default();
    let users: HashMap<String, String> = data
        .get("users")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|u| Some((id_str(u.get("id"))?, user_name(u)?.to_owned())))
        .collect();

    match (listed(data, "relationships"), previous) {
        (Some(relationships), _) => {
            for rel in &relationships {
                let Some(id) = id_str(rel.get("id")) else {
                    continue;
                };
                let name = rel_name(rel, &users, &id);
                match rel.get("type").and_then(Value::as_u64) {
                    Some(1) => {
                        let name = known_name(name, &id, previous.and_then(|p| p.friends.get(&id)));
                        snap.friends.insert(id, name);
                    }
                    Some(3) => {
                        let name = known_name(
                            name,
                            &id,
                            previous.and_then(|p| p.incoming_requests.get(&id)),
                        );
                        snap.incoming_requests.insert(id, name);
                    }
                    Some(4) => {
                        let name = known_name(
                            name,
                            &id,
                            previous.and_then(|p| p.outgoing_requests.get(&id)),
                        );
                        snap.outgoing_requests.insert(id, name);
                    }
                    Some(2) => {
                        snap.blocked.insert(id);
                    }
                    _ => {}
                }
            }
        }
        (None, Some(previous)) => {
            snap.friends = previous.friends.clone();
            snap.incoming_requests = previous.incoming_requests.clone();
            snap.outgoing_requests = previous.outgoing_requests.clone();
            snap.blocked = previous.blocked.clone();
        }
        (None, None) => {}
    }

    match (listed(data, "private_channels"), previous) {
        (Some(channels), _) => {
            for channel in &channels {
                if channel.get("type").and_then(Value::as_u64) != Some(3) {
                    continue;
                }
                let Some(id) = id_str(channel.get("id")) else {
                    continue;
                };
                let name = group_name(channel, &users);
                snap.groups.insert(id, name);
            }
        }
        (None, Some(previous)) => snap.groups = previous.groups.clone(),
        (None, None) => {}
    }
    snap
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::ready_snapshot;
    use crate::plugins::notifications_state::RelationshipSnapshot;

    fn baseline() -> RelationshipSnapshot {
        let mut snap = RelationshipSnapshot::default();
        snap.friends.insert("10".to_owned(), "Sam".to_owned());
        snap.incoming_requests.insert("11".to_owned(), "Kim".to_owned());
        snap.blocked.insert("12".to_owned());
        snap.groups.insert("20".to_owned(), "Raid".to_owned());
        snap
    }

    #[test]
    fn empty_lists_keep_the_previous_people() {
        let snap = ready_snapshot(
            &json!({"relationships": [], "private_channels": []}),
            Some(&baseline()),
        );
        assert_eq!(snap, baseline());
    }

    #[test]
    fn missing_lists_keep_the_previous_people() {
        let snap = ready_snapshot(&json!({"guilds": []}), Some(&baseline()));
        assert_eq!(snap, baseline());
    }

    #[test]
    fn missing_lists_on_first_run_give_an_empty_baseline() {
        let snap = ready_snapshot(&json!({}), None);
        assert_eq!(snap, RelationshipSnapshot::default());
    }

    #[test]
    fn listed_relationships_replace_the_previous_ones() {
        let snap = ready_snapshot(
            &json!({
                "relationships": [{"id": "10", "type": 1, "user": {"username": "sam"}}],
                "private_channels": [{"id": "21", "type": 3, "name": "Squad"}]
            }),
            Some(&baseline()),
        );
        assert_eq!(snap.friends.len(), 1);
        assert!(snap.incoming_requests.is_empty());
        assert!(snap.blocked.is_empty());
        assert_eq!(snap.groups.keys().collect::<Vec<_>>(), ["21"]);
    }

    #[test]
    fn nameless_relationship_keeps_the_known_name() {
        let snap = ready_snapshot(
            &json!({"relationships": [{"id": "10", "type": 1}]}),
            Some(&baseline()),
        );
        assert_eq!(snap.friends["10"], "Sam");
    }
}
