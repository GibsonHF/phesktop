use std::sync::PoisonError;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::plugins::api::actions::Method;

use super::discord::{channel_info, rest_get, rest_json, ApiError, ChannelInfo, Discord};
use super::format::{assert_snowflake, utf16_len};
use super::http::Request;
use super::router::{json_body, App};

const SEND_INTERVAL: Duration = Duration::from_secs(5);
const MAX_MESSAGE_LENGTH: usize = 2000;
const REPLY_SNIPPET_LENGTH: usize = 200;

#[derive(Default)]
pub(super) struct SendGate {
    last: Option<Instant>,
    pending: bool,
}

impl SendGate {
    #[cfg(test)]
    pub(super) fn mark_pending_for_tests(&mut self) {
        self.pending = true;
    }
}

struct SendBody {
    channel: String,
    content: String,
    reply_to: Option<String>,
}

fn parse_send_body(request: &Request) -> Result<SendBody, ApiError> {
    let body = json_body(request)?;
    let invalid = || {
        ApiError::new(
            400,
            "Body must be { channel: string, content: string, replyTo?: string }",
        )
    };
    let (Some(channel), Some(content)) = (body["channel"].as_str(), body["content"].as_str())
    else {
        return Err(invalid());
    };
    let reply_to = match body.get("replyTo") {
        None => None,
        Some(Value::String(id)) => Some(id.clone()),
        Some(_) => return Err(invalid()),
    };
    Ok(SendBody {
        channel: channel.to_owned(),
        content: content.to_owned(),
        reply_to,
    })
}

pub(super) fn describe_channel(info: &ChannelInfo) -> String {
    if info.is_private() {
        format!("Direct message with {}", info.display_name())
    } else {
        format!(
            "{} #{}",
            info.guild_name.as_deref().unwrap_or("Unknown server"),
            info.channel.name.as_deref().unwrap_or_default()
        )
    }
}

fn approval_text(destination: &str, content: &str, reply: Option<(&str, &str)>) -> String {
    let mut text = format!("Claude wants to send a message.\n\nTo: {destination}\n");
    if let Some((author, snippet)) = reply {
        text.push_str(&format!("\nReplying to {author}: {snippet}\n"));
    }
    text.push_str(&format!("\n{content}\n\nSend it?"));
    text
}

fn find_reply(d: &dyn Discord, channel: &str, reply_to: &str) -> Result<Value, ApiError> {
    assert_snowflake(Some(reply_to), "replyTo")?;
    let (_, body) = rest_get(
        d,
        &format!("/channels/{channel}/messages"),
        &[("around", Some(reply_to)), ("limit", Some("1"))],
    )?;
    body.as_array()
        .and_then(|messages| messages.iter().find(|m| m["id"].as_str() == Some(reply_to)))
        .cloned()
        .ok_or_else(|| ApiError::new(500, "Could not find the message to reply to"))
}

fn send_message(d: &dyn Discord, body: SendBody) -> Result<Value, ApiError> {
    let SendBody {
        channel,
        content,
        reply_to,
    } = body;
    assert_snowflake(Some(&channel), "channel")?;
    if content.trim().is_empty() {
        return Err(ApiError::new(500, "Message content is empty"));
    }
    if utf16_len(&content) > MAX_MESSAGE_LENGTH {
        return Err(ApiError::new(
            500,
            format!("Message is longer than {MAX_MESSAGE_LENGTH} characters"),
        ));
    }
    let info = channel_info(d, &channel)?
        .ok_or_else(|| ApiError::new(500, "Unknown channel, the client has not loaded it"))?;

    let reply = match reply_to.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => Some(find_reply(d, &channel, id)?),
        None => None,
    };
    let snippet = reply.as_ref().map(|message| {
        let text = message["content"].as_str().unwrap_or_default();
        text.chars().take(REPLY_SNIPPET_LENGTH).collect::<String>()
    });
    let reply_context = reply
        .as_ref()
        .zip(snippet.as_deref())
        .map(|(message, snippet)| {
            (
                message["author"]["global_name"]
                    .as_str()
                    .or_else(|| message["author"]["username"].as_str())
                    .unwrap_or_default(),
                snippet,
            )
        });

    let text = approval_text(&describe_channel(&info), &content, reply_context);
    if !d.confirm(&text)? {
        return Ok(json!({ "sent": false, "reason": "cancelled" }));
    }

    let mut payload = Map::new();
    payload.insert("content".into(), json!(content));
    if let Some(message_id) = reply.as_ref().and_then(|message| message["id"].as_str()) {
        let mut reference = Map::new();
        reference.insert("channel_id".into(), json!(channel));
        reference.insert("message_id".into(), json!(message_id));
        if let Some(guild) = info.channel.guild_id {
            reference.insert("guild_id".into(), json!(guild.to_string()));
        }
        payload.insert("message_reference".into(), Value::Object(reference));
    }

    let (_, sent) = rest_json(
        d,
        Method::Post,
        &format!("/channels/{channel}/messages"),
        Some(Value::Object(payload)),
    )?;
    let id = sent["id"].as_str().ok_or_else(|| {
        ApiError::new(
            500,
            "Discord did not confirm the message was sent, check the channel",
        )
    })?;
    Ok(json!({
        "sent": true,
        "id": id,
        "link": format!("https://discord.com/channels/{}/{channel}/{id}", info.guild_key()),
    }))
}

pub(super) fn handle(app: &App, d: &dyn Discord, request: &Request) -> Result<Value, ApiError> {
    let body = parse_send_body(request)?;

    {
        let mut gate = app.send_gate.lock().unwrap_or_else(PoisonError::into_inner);
        if gate.pending {
            return Err(ApiError::new(
                409,
                "Another message is waiting for approval",
            ));
        }
        let now = d.now();
        if gate.last.is_some_and(|last| now < last + SEND_INTERVAL) {
            return Err(ApiError::new(
                429,
                "Sending is limited to one message every 5 seconds",
            ));
        }
        gate.pending = true;
        gate.last = Some(now);
    }

    let result = send_message(d, body);

    let mut gate = app.send_gate.lock().unwrap_or_else(PoisonError::into_inner);
    gate.pending = false;
    gate.last = Some(d.now());
    result
}
