use std::collections::HashMap;

use serde_json::Value;

pub(super) fn id_str(v: Option<&Value>) -> Option<String> {
    let v = v?;
    v.as_str()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| v.as_u64().map(|n| n.to_string()))
}

pub(super) fn user_name(u: &Value) -> Option<&str> {
    u.get("global_name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| u.get("username").and_then(Value::as_str))
}

pub(super) fn rel_name(rel: &Value, users: &HashMap<String, String>, fallback_id: &str) -> String {
    let user_id = id_str(rel.get("user_id"));
    rel.get("user")
        .and_then(user_name)
        .or_else(|| {
            users
                .get(user_id.as_deref().unwrap_or(fallback_id))
                .map(String::as_str)
        })
        .or_else(|| rel.get("nickname").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_id)
        .to_owned()
}

pub(super) fn group_name(ch: &Value, users: &HashMap<String, String>) -> String {
    if let Some(name) = ch
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return name.to_owned();
    }
    let mut names: Vec<&str> = Vec::new();
    for r in ch
        .get("recipients")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        names.extend(user_name(r));
    }
    for id in ch
        .get("recipient_ids")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        names.extend(id.as_str().and_then(|id| users.get(id)).map(String::as_str));
    }
    if names.is_empty() {
        "Group DM".to_owned()
    } else {
        names.join(", ")
    }
}
