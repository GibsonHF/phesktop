use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::plugins::api::actions::{Method, RestError, RestResponse, StoreChannel, ToastKind};

use super::discord::{ChannelInfo, Discord, DiscordError, GuildEntry};
use super::http::{parse_request, Reply, Request};
use super::router::{route, App};

pub(super) const TEST_PORT: u16 = 39017;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct RestCall {
    pub method: Method,
    pub path: String,
    pub body: Option<Value>,
}

pub(super) struct MockDiscord {
    pub calls: Mutex<Vec<RestCall>>,
    pub confirms: Mutex<Vec<String>>,
    pub toasts: Mutex<Vec<(String, ToastKind)>>,
    pub sleeps: Mutex<Vec<Duration>>,
    pub guilds: Mutex<Vec<GuildEntry>>,
    pub guild_channels: Mutex<HashMap<u64, Vec<StoreChannel>>>,
    pub channels: Mutex<HashMap<u64, ChannelInfo>>,
    responses: Mutex<HashMap<String, VecDeque<Result<RestResponse, RestError>>>>,
    approvals: Mutex<VecDeque<bool>>,
    clock: Mutex<Instant>,
}

impl MockDiscord {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::default(),
            confirms: Mutex::default(),
            toasts: Mutex::default(),
            sleeps: Mutex::default(),
            guilds: Mutex::default(),
            guild_channels: Mutex::default(),
            channels: Mutex::default(),
            responses: Mutex::default(),
            approvals: Mutex::default(),
            clock: Mutex::new(Instant::now()),
        })
    }

    pub(super) fn reply(&self, method: Method, path: &str, status: u16, body: Value) {
        self.queue(
            method,
            path,
            Ok(RestResponse {
                status,
                body: body.to_string().into_bytes(),
            }),
        );
    }

    pub(super) fn fail(&self, method: Method, path: &str, error: RestError) {
        self.queue(method, path, Err(error));
    }

    fn queue(&self, method: Method, path: &str, result: Result<RestResponse, RestError>) {
        self.responses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(format!("{method:?} {path}"))
            .or_default()
            .push_back(result);
    }

    pub(super) fn approve(&self, answer: bool) {
        self.approvals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(answer);
    }

    pub(super) fn advance(&self, by: Duration) {
        *self.clock.lock().unwrap_or_else(PoisonError::into_inner) += by;
    }

    pub(super) fn add_channel(&self, info: ChannelInfo) {
        self.channels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(info.channel.id, info);
    }

    pub(super) fn rest_calls(&self) -> Vec<RestCall> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(super) fn sleep_log(&self) -> Vec<Duration> {
        self.sleeps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Discord for MockDiscord {
    fn rest(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<RestResponse, DiscordError> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(RestCall {
                method,
                path: path.to_owned(),
                body,
            });
        let next = self
            .responses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&format!("{method:?} {path}"))
            .and_then(VecDeque::pop_front);
        match next {
            Some(result) => result.map_err(DiscordError::Rest),
            None => Err(DiscordError::Rest(RestError::Status(404, String::new()))),
        }
    }

    fn guilds(&self) -> Result<Vec<GuildEntry>, DiscordError> {
        Ok(self
            .guilds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    fn guild_name(&self, id: u64) -> Result<Option<String>, DiscordError> {
        let guilds = self.guilds.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(guilds
            .iter()
            .find(|guild| guild.id == id)
            .map(|guild| guild.name.clone()))
    }

    fn guild_channels(&self, guild: u64) -> Result<Vec<StoreChannel>, DiscordError> {
        let map = self
            .guild_channels
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Ok(map.get(&guild).cloned().unwrap_or_default())
    }

    fn channels(&self, ids: &[u64]) -> Result<HashMap<u64, ChannelInfo>, DiscordError> {
        let known = self.channels.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(ids
            .iter()
            .filter_map(|id| known.get(id).map(|info| (*id, info.clone())))
            .collect())
    }

    fn confirm(&self, text: &str) -> Result<bool, DiscordError> {
        self.confirms
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(text.to_owned());
        let answer = self
            .approvals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        Ok(answer.unwrap_or(false))
    }

    fn toast(&self, text: &str, kind: ToastKind) {
        self.toasts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((text.to_owned(), kind));
    }

    fn sleep(&self, duration: Duration) {
        self.sleeps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(duration);
        self.advance(duration);
    }

    fn now(&self) -> Instant {
        *self.clock.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(super) fn guild_channel(id: u64, guild: u64, name: &str) -> ChannelInfo {
    ChannelInfo {
        channel: StoreChannel {
            id,
            guild_id: Some(guild),
            name: Some(name.to_owned()),
            kind: 0,
            ..Default::default()
        },
        recipient_names: Vec::new(),
        guild_name: Some("Lab".to_owned()),
    }
}

pub(super) fn dm_channel(id: u64, recipients: &[(u64, &str)]) -> ChannelInfo {
    ChannelInfo {
        channel: StoreChannel {
            id,
            recipients: recipients.iter().map(|(user, _)| *user).collect(),
            kind: 1,
            ..Default::default()
        },
        recipient_names: recipients
            .iter()
            .map(|(_, name)| (*name).to_owned())
            .collect(),
        guild_name: None,
    }
}

pub(super) fn raw_request(
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Request {
    let mut raw = format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{TEST_PORT}\r\n");
    for (name, value) in headers {
        raw.push_str(&format!("{name}: {value}\r\n"));
    }
    raw.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    parse_request(&mut Cursor::new(raw.into_bytes())).expect("request parses")
}

pub(super) fn get(target: &str) -> Request {
    raw_request("GET", target, &[], "")
}

pub(super) fn post_json(target: &str, body: &Value) -> Request {
    raw_request(
        "POST",
        target,
        &[("Content-Type", "application/json")],
        &body.to_string(),
    )
}

pub(super) fn call(app: &App, discord: &Arc<MockDiscord>, request: &Request) -> Reply {
    let shared: Arc<dyn Discord> = Arc::clone(discord) as Arc<dyn Discord>;
    route(app, &shared, TEST_PORT, request)
}

pub(super) fn fast_app() -> App {
    App::with_intervals(
        Duration::from_secs(2),
        Duration::from_secs(3600),
        Duration::from_millis(5),
    )
}

pub(super) fn message(id: &str, channel: &str, author: &str, content: &str) -> Value {
    json!({
        "id": id,
        "channel_id": channel,
        "author": { "id": "7", "username": author, "global_name": null },
        "content": content,
        "timestamp": "2026-01-01T00:00:00.000000+00:00",
        "attachments": [],
    })
}
