use std::collections::HashSet;
use std::time::Duration;

use serde_json::{json, Value};

use super::discord::{channel_info, rest_get, ApiError, ChannelInfo, Discord};
use super::format::{assert_snowflake, format_message, format_thread, js_number};
use super::http::Request;

const MAX_INDEX_RETRIES: usize = 2;
const MIN_RETRY_DELAY: Duration = Duration::from_secs(2);
const DEFAULT_MESSAGE_LIMIT: f64 = 50.0;
const MAX_MESSAGE_LIMIT: f64 = 100.0;
const THREAD_PAGE_SIZE: &str = "25";

struct ResolvedChannel {
    name: Option<Value>,
    guild_id: String,
}

fn resolve_channel(d: &dyn Discord, channel: &str) -> Result<ResolvedChannel, ApiError> {
    assert_snowflake(Some(channel), "channel")?;
    if let Some(info) = channel_info(d, channel)? {
        return Ok(ResolvedChannel {
            name: Some(json!(info.display_name())),
            guild_id: info.guild_key(),
        });
    }
    let (_, body) = rest_get(d, &format!("/channels/{channel}"), &[])?;
    Ok(ResolvedChannel {
        name: body.get("name").cloned(),
        guild_id: body["guild_id"].as_str().unwrap_or("@me").to_owned(),
    })
}

fn author_matches(user: &Value, name: &str) -> bool {
    ["username", "global_name"]
        .iter()
        .filter_map(|key| user[*key].as_str())
        .any(|candidate| candidate.to_lowercase() == name)
}

fn resolve_author_id(
    d: &dyn Discord,
    author: &str,
    dm: Option<&ChannelInfo>,
    guild: Option<&str>,
) -> Result<String, ApiError> {
    if author.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(author.to_owned());
    }
    let name = author.to_lowercase();
    let from_dm = dm.and_then(|info| {
        info.recipient_names
            .iter()
            .position(|recipient| recipient.to_lowercase() == name)
            .map(|index| info.channel.recipients[index].to_string())
    });
    if let Some(id) = from_dm {
        return Ok(id);
    }
    if let Some(guild) = guild.filter(|_| dm.is_none()) {
        let path = format!("/guilds/{guild}/members/search");
        let (_, body) = rest_get(d, &path, &[("query", Some(author)), ("limit", Some("10"))])?;
        let found = body.as_array().and_then(|members| {
            members
                .iter()
                .find(|member| author_matches(&member["user"], &name))
        });
        if let Some(id) = found.and_then(|member| member["user"]["id"].as_str()) {
            return Ok(id.to_owned());
        }
    }
    Err(ApiError::new(
        500,
        format!("Could not find a user named \"{author}\", pass a user id instead"),
    ))
}

fn request_search(
    d: &dyn Discord,
    url: &str,
    query: &[(&str, Option<&str>)],
) -> Result<Value, ApiError> {
    let mut attempt = 0;
    loop {
        let (status, body) = rest_get(d, url, query)?;
        if status != 202 {
            return Ok(body);
        }
        if attempt == MAX_INDEX_RETRIES {
            return Err(ApiError::new(
                500,
                "Discord is still indexing this server, try again shortly",
            ));
        }
        let retry_after = body["retry_after"].as_f64().unwrap_or(0.0).max(0.0);
        d.sleep(Duration::from_secs_f64(retry_after).max(MIN_RETRY_DELAY));
        attempt += 1;
    }
}

pub(super) fn search(d: &dyn Discord, request: &Request) -> Result<Value, ApiError> {
    let guild = request.param("guild");
    let channel = request.param("channel");
    let dm = match channel {
        Some(id) => channel_info(d, id)?.filter(ChannelInfo::is_private),
        None => None,
    };

    let (url, guild_key) = if dm.is_some() {
        assert_snowflake(channel, "channel")?;
        (
            format!("/channels/{}/messages/search", channel.unwrap_or_default()),
            "@me".to_owned(),
        )
    } else {
        assert_snowflake(guild, "guild")?;
        let guild = guild.unwrap_or_default();
        (format!("/guilds/{guild}/messages/search"), guild.to_owned())
    };

    let author_id = request
        .param("author")
        .map(|author| resolve_author_id(d, author, dm.as_ref(), guild))
        .transpose()?;
    let channel_filter = if dm.is_some() { None } else { channel };
    let query = [
        ("content", request.param("content")),
        ("author_id", author_id.as_deref()),
        ("channel_id", channel_filter),
        ("has", request.param("has")),
        ("min_id", request.param("min_id")),
        ("max_id", request.param("max_id")),
        ("offset", request.param("offset")),
        ("sort_by", request.param("sort_by")),
        ("sort_order", request.param("sort_order")),
    ];
    let body = request_search(d, &url, &query)?;

    let hits: Vec<&Value> = body["messages"]
        .as_array()
        .map(|groups| {
            groups
                .iter()
                .flat_map(|group| match group.as_array() {
                    Some(items) => items.iter().collect(),
                    None => vec![group],
                })
                .filter(|message| message["hit"].as_bool().unwrap_or(false))
                .collect()
        })
        .unwrap_or_default();

    let channel_ids: Vec<u64> = hits
        .iter()
        .filter_map(|message| message["channel_id"].as_str()?.parse().ok())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let channels = d.channels(&channel_ids)?;

    let messages: Vec<Value> = hits
        .into_iter()
        .map(|message| {
            let name = message["channel_id"]
                .as_str()
                .and_then(|id| id.parse::<u64>().ok())
                .and_then(|id| channels.get(&id))
                .map(|info| json!(info.channel.name.clone().unwrap_or_default()));
            format_message(message, name, &guild_key)
        })
        .collect();

    Ok(json!({ "totalResults": body["total_results"], "messages": messages }))
}

pub(super) fn messages(d: &dyn Discord, request: &Request) -> Result<Value, ApiError> {
    let channel = request.param("channel").unwrap_or_default();
    let resolved = resolve_channel(d, channel)?;
    let before = request.param("before");
    let after = request.param("after");
    if before.is_some() {
        assert_snowflake(before, "before")?;
    }
    if after.is_some() {
        assert_snowflake(after, "after")?;
    }

    let requested = request
        .params
        .get("limit")
        .map_or(DEFAULT_MESSAGE_LIMIT, |limit| js_number(limit));
    if !requested.is_finite() || requested.fract() != 0.0 || requested < 1.0 {
        return Err(ApiError::new(
            500,
            "Invalid limit, expected a positive integer",
        ));
    }
    let limit = requested.min(MAX_MESSAGE_LIMIT).to_string();

    let (_, body) = rest_get(
        d,
        &format!("/channels/{channel}/messages"),
        &[
            ("limit", Some(&limit)),
            ("before", before),
            ("after", after),
        ],
    )?;
    let messages: Vec<Value> = body
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|message| format_message(message, resolved.name.clone(), &resolved.guild_id))
                .collect()
        })
        .unwrap_or_default();
    Ok(Value::Array(messages))
}

pub(super) fn pins(d: &dyn Discord, channel: &str) -> Result<Value, ApiError> {
    let resolved = resolve_channel(d, channel)?;
    let (_, body) = rest_get(d, &format!("/channels/{channel}/messages/pins"), &[])?;
    let pins: Vec<Value> = body["items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    let mut message =
                        format_message(&item["message"], resolved.name.clone(), &resolved.guild_id);
                    message["pinnedAt"] = item["pinned_at"].clone();
                    message
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Value::Array(pins))
}

pub(super) fn threads(
    d: &dyn Discord,
    channel: &str,
    offset: Option<&str>,
) -> Result<Value, ApiError> {
    let resolved = resolve_channel(d, channel)?;

    let active: Vec<Value> = if resolved.guild_id == "@me" {
        Vec::new()
    } else {
        let (_, body) = rest_get(
            d,
            &format!("/guilds/{}/threads/active", resolved.guild_id),
            &[],
        )?;
        body["threads"]
            .as_array()
            .map(|threads| {
                threads
                    .iter()
                    .filter(|thread| thread["parent_id"].as_str() == Some(channel))
                    .map(format_thread)
                    .collect()
            })
            .unwrap_or_default()
    };

    let (_, body) = rest_get(
        d,
        &format!("/channels/{channel}/threads/search"),
        &[
            ("archived", Some("true")),
            ("sort_by", Some("last_message_time")),
            ("sort_order", Some("desc")),
            ("limit", Some(THREAD_PAGE_SIZE)),
            ("offset", offset),
        ],
    )?;
    let archived: Vec<Value> = body["threads"]
        .as_array()
        .map(|threads| threads.iter().map(format_thread).collect())
        .unwrap_or_default();

    Ok(json!({
        "active": active,
        "archived": archived,
        "hasMoreArchived": body["has_more"],
    }))
}
