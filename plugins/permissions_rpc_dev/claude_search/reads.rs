use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use serde_json::{json, Map, Value};

use super::discord::{rest_get, ApiError, Discord};
use super::format::assert_snowflake;
use super::router::{App, FlagGuard};

const MEMBER_QUERY_CHARSET: &str = "abcdefghijklmnopqrstuvwxyz0123456789_.";
const MEMBER_QUERY_LIMIT: usize = 100;
const MEMBER_QUERY_INTERVAL: Duration = Duration::from_secs(1);
pub(super) const MAX_MEMBER_QUERIES: usize = 150;

pub(super) fn guilds(d: &dyn Discord) -> Result<Value, ApiError> {
    let guilds: Vec<Value> = d
        .guilds()?
        .into_iter()
        .map(|guild| json!({ "id": guild.id.to_string(), "name": guild.name }))
        .collect();
    Ok(Value::Array(guilds))
}

pub(super) fn channels(d: &dyn Discord, guild: &str) -> Result<Value, ApiError> {
    let Ok(guild) = guild.parse::<u64>() else {
        return Ok(json!([]));
    };
    let channels: Vec<Value> = d
        .guild_channels(guild)?
        .into_iter()
        .map(|channel| {
            json!({
                "id": channel.id.to_string(),
                "name": channel.name,
                "type": channel.kind,
            })
        })
        .collect();
    Ok(Value::Array(channels))
}

pub(super) fn user_label(user: &Value) -> String {
    user["global_name"]
        .as_str()
        .or_else(|| user["username"].as_str())
        .unwrap_or_default()
        .to_owned()
}

fn recipient_labels(channel: &Value) -> Vec<String> {
    channel["recipients"]
        .as_array()
        .map(|users| users.iter().map(user_label).collect())
        .unwrap_or_default()
}

fn last_message_id(channel: &Value) -> u64 {
    channel["last_message_id"]
        .as_str()
        .and_then(|id| id.parse().ok())
        .unwrap_or(0)
}

pub(super) fn dms(d: &dyn Discord) -> Result<Value, ApiError> {
    let (_, body) = rest_get(d, "/users/@me/channels", &[])?;
    let mut channels: Vec<&Value> = body
        .as_array()
        .map(|all| all.iter().collect())
        .unwrap_or_default();
    channels.sort_by_key(|channel| std::cmp::Reverse(last_message_id(channel)));

    let entries: Vec<Value> = channels
        .into_iter()
        .map(|channel| {
            let recipients = recipient_labels(channel);
            let name = match channel["name"].as_str() {
                Some(name) if !name.is_empty() => name.to_owned(),
                _ => recipients.join(", "),
            };
            json!({
                "id": channel["id"],
                "type": channel["type"],
                "name": name,
                "recipients": recipients,
                "lastMessageId": channel["last_message_id"],
            })
        })
        .collect();
    Ok(Value::Array(entries))
}

pub(super) fn members(app: &App, d: &dyn Discord, guild: &str) -> Result<Value, ApiError> {
    assert_snowflake(Some(guild), "guild")?;
    let Some(_running) = FlagGuard::acquire(&app.members_running) else {
        return Err(ApiError::new(
            500,
            "A member fetch is already running, try again when it finishes",
        ));
    };

    let mut pending: VecDeque<String> = MEMBER_QUERY_CHARSET.chars().map(String::from).collect();
    let mut found: BTreeMap<u64, Value> = BTreeMap::new();
    let mut queries = 0;
    let path = format!("/guilds/{guild}/members/search");

    let mut truncated = false;
    while let Some(query) = pending.pop_front() {
        if queries >= MAX_MEMBER_QUERIES {
            truncated = true;
            break;
        }
        if queries > 0 {
            d.sleep(MEMBER_QUERY_INTERVAL);
        }
        let (_, body) = rest_get(d, &path, &[("query", Some(&query)), ("limit", Some("100"))])?;
        let batch = body.as_array().map(Vec::as_slice).unwrap_or_default();
        queries += 1;

        if batch.len() >= MEMBER_QUERY_LIMIT {
            pending.extend(
                MEMBER_QUERY_CHARSET
                    .chars()
                    .map(|next| format!("{query}{next}")),
            );
        }
        for member in batch {
            let user = &member["user"];
            let Some(id) = user["id"].as_str().and_then(|id| id.parse().ok()) else {
                continue;
            };
            if user["bot"].as_bool().unwrap_or(false) {
                continue;
            }
            found.insert(
                id,
                json!({
                    "id": user["id"],
                    "username": user["username"],
                    "globalName": user["global_name"],
                    "nick": member["nick"],
                }),
            );
        }
    }

    let members: Vec<Value> = found.into_values().collect();
    let mut out = Map::new();
    out.insert("guild".into(), json!(guild));
    if let Some(name) = guild
        .parse()
        .ok()
        .map(|id| d.guild_name(id))
        .transpose()?
        .flatten()
    {
        out.insert("guildName".into(), json!(name));
    }
    out.insert("count".into(), json!(members.len()));
    out.insert("queries".into(), json!(queries));
    if truncated {
        out.insert("truncated".into(), json!(true));
    }
    out.insert("members".into(), Value::Array(members));
    Ok(Value::Object(out))
}
