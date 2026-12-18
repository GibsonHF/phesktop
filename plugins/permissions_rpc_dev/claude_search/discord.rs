use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::plugins::api::actions::{
    self, Method, RestError, RestResponse, StoreChannel, ToastKind,
};

use super::format::with_query;
use super::CLAUDE_SEARCH_SPEC;

const REST_TIMEOUT: Duration = Duration::from_secs(30);
const STORE_TIMEOUT: Duration = Duration::from_secs(10);
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, PartialEq)]
pub(super) struct ApiError {
    pub status: u16,
    pub message: String,
}

impl ApiError {
    pub(super) fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum DiscordError {
    Unavailable,
    TimedOut,
    Rest(RestError),
}

impl From<DiscordError> for ApiError {
    fn from(error: DiscordError) -> Self {
        let message = match error {
            DiscordError::Unavailable => "Discord actions are not available right now".to_owned(),
            DiscordError::TimedOut => "Discord did not respond in time".to_owned(),
            DiscordError::Rest(RestError::Api {
                status, message, ..
            }) => rest_message(status, &message),
            DiscordError::Rest(RestError::Status(status, text)) => rest_message(status, &text),
            DiscordError::Rest(RestError::RateLimited { .. }) => {
                rest_message(429, "You are being rate limited.")
            }
            DiscordError::Rest(RestError::Transport) => "Discord request failed".to_owned(),
        };
        Self::new(500, message)
    }
}

fn rest_message(status: u16, message: &str) -> String {
    let message = if message.is_empty() {
        "unknown error"
    } else {
        message
    };
    format!("Discord returned {status}: {message}")
}

#[derive(Clone, Debug)]
pub(super) struct GuildEntry {
    pub id: u64,
    pub name: String,
}

#[derive(Clone, Debug)]
pub(super) struct ChannelInfo {
    pub channel: StoreChannel,
    pub recipient_names: Vec<String>,
    pub guild_name: Option<String>,
}

impl ChannelInfo {
    pub(super) fn is_private(&self) -> bool {
        self.channel.guild_id.is_none()
    }

    pub(super) fn display_name(&self) -> String {
        match &self.channel.name {
            Some(name) => name.clone(),
            None if self.is_private() => self.recipient_names.join(", "),
            None => String::new(),
        }
    }

    pub(super) fn guild_key(&self) -> String {
        self.channel
            .guild_id
            .map_or_else(|| "@me".to_owned(), |id| id.to_string())
    }
}

pub(super) trait Discord: Send + Sync {
    fn rest(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<RestResponse, DiscordError>;
    fn guilds(&self) -> Result<Vec<GuildEntry>, DiscordError>;
    fn guild_name(&self, id: u64) -> Result<Option<String>, DiscordError>;
    fn guild_channels(&self, guild: u64) -> Result<Vec<StoreChannel>, DiscordError>;
    fn channels(&self, ids: &[u64]) -> Result<HashMap<u64, ChannelInfo>, DiscordError>;
    fn confirm(&self, text: &str) -> Result<bool, DiscordError>;
    fn toast(&self, text: &str, kind: ToastKind);
    fn sleep(&self, duration: Duration);
    fn now(&self) -> Instant;
}

pub(super) fn channel_info(d: &dyn Discord, id: &str) -> Result<Option<ChannelInfo>, ApiError> {
    let Ok(id) = id.parse::<u64>() else {
        return Ok(None);
    };
    Ok(d.channels(&[id])?.remove(&id))
}

pub(super) fn rest_json(
    d: &dyn Discord,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<(u16, Value), ApiError> {
    let response = d.rest(method, path, body)?;
    if !(200..300).contains(&response.status) {
        return Err(ApiError::new(500, rest_message(response.status, "")));
    }
    let parsed = if response.body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&response.body)
            .map_err(|_| ApiError::new(500, "Discord returned an unreadable response"))?
    };
    Ok((response.status, parsed))
}

pub(super) fn rest_get(
    d: &dyn Discord,
    path: &str,
    query: &[(&str, Option<&str>)],
) -> Result<(u16, Value), ApiError> {
    rest_json(d, Method::Get, &with_query(path, query), None)
}

pub(super) struct Live;

fn bridge<T: Send + 'static>(
    timeout: Duration,
    queue: impl FnOnce(mpsc::Sender<T>) -> bool,
) -> Result<T, DiscordError> {
    let (sender, receiver) = mpsc::channel();
    if !queue(sender) {
        return Err(DiscordError::Unavailable);
    }
    receiver.recv_timeout(timeout).map_err(|error| match error {
        mpsc::RecvTimeoutError::Timeout => DiscordError::TimedOut,
        mpsc::RecvTimeoutError::Disconnected => DiscordError::Unavailable,
    })
}

fn read_store<R: Send + 'static>(
    f: impl FnOnce(&actions::StoreView<'_>) -> R + Send + 'static,
) -> Result<R, DiscordError> {
    let result = bridge(STORE_TIMEOUT, |sender| {
        crate::actions::with_plugin_scope(CLAUDE_SEARCH_SPEC.id, || {
            actions::read(f, move |value| {
                let _ = sender.send(value);
            })
        })
    })?;
    result.ok_or(DiscordError::Unavailable)
}

fn display_user(view: &actions::StoreView<'_>, id: u64) -> String {
    view.user(id).map_or_else(
        || id.to_string(),
        |user| user.global_name.unwrap_or(user.username),
    )
}

impl Discord for Live {
    fn rest(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<RestResponse, DiscordError> {
        let path = path.to_owned();
        bridge(REST_TIMEOUT, |sender| {
            crate::actions::with_plugin_scope(CLAUDE_SEARCH_SPEC.id, || {
                actions::rest(method, &path, body, move |result| {
                    let _ = sender.send(result);
                })
            })
        })?
        .map_err(DiscordError::Rest)
    }

    fn guilds(&self) -> Result<Vec<GuildEntry>, DiscordError> {
        read_store(|view| {
            view.guild_ids()
                .into_iter()
                .filter_map(|id| view.guild(id))
                .map(|guild| GuildEntry {
                    id: guild.id,
                    name: guild.name,
                })
                .collect()
        })
    }

    fn guild_name(&self, id: u64) -> Result<Option<String>, DiscordError> {
        read_store(move |view| view.guild(id).map(|guild| guild.name))
    }

    fn guild_channels(&self, guild: u64) -> Result<Vec<StoreChannel>, DiscordError> {
        read_store(move |view| {
            view.guild(guild)
                .map(|guild| {
                    guild
                        .channel_ids
                        .into_iter()
                        .filter_map(|id| view.channel(id))
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    fn channels(&self, ids: &[u64]) -> Result<HashMap<u64, ChannelInfo>, DiscordError> {
        let ids = ids.to_vec();
        read_store(move |view| {
            ids.into_iter()
                .filter_map(|id| {
                    let channel = view.channel(id)?;
                    let recipient_names = channel
                        .recipients
                        .iter()
                        .map(|&user| display_user(view, user))
                        .collect();
                    let guild_name = channel
                        .guild_id
                        .and_then(|guild| view.guild(guild))
                        .map(|guild| guild.name);
                    Some((
                        id,
                        ChannelInfo {
                            channel,
                            recipient_names,
                            guild_name,
                        },
                    ))
                })
                .collect()
        })
    }

    fn confirm(&self, text: &str) -> Result<bool, DiscordError> {
        let answer = bridge(APPROVAL_TIMEOUT, |sender| {
            crate::actions::with_plugin_scope(CLAUDE_SEARCH_SPEC.id, || {
                actions::confirm(text, move |approved| {
                    let _ = sender.send(approved);
                })
            })
        });
        match answer {
            Err(DiscordError::TimedOut) => Ok(false),
            other => other,
        }
    }

    fn toast(&self, text: &str, kind: ToastKind) {
        crate::actions::with_plugin_scope(CLAUDE_SEARCH_SPEC.id, || {
            actions::toast(text, kind);
        });
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn now(&self) -> Instant {
        Instant::now()
    }
}
