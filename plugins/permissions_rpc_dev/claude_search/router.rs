use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::discord::{ApiError, Discord};
use super::http::{Body, Reply, Request};
use super::relay::Relay;
use super::send::SendGate;
use super::{reads, relay, search, send};

const SEARCH_INTERVAL: Duration = Duration::from_secs(2);
const FLUSH_INTERVAL: Duration = Duration::from_secs(60);
const RELAY_SEND_INTERVAL: Duration = Duration::from_secs(5);

pub(super) struct FlagGuard<'a>(&'a AtomicBool);

impl<'a> FlagGuard<'a> {
    pub(super) fn acquire(flag: &'a AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(flag))
    }
}

impl Drop for FlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(super) struct Throttle {
    interval: Duration,
    last_start: Mutex<Option<Instant>>,
}

impl Throttle {
    pub(super) fn new(interval: Duration) -> Self {
        Self {
            interval,
            last_start: Mutex::new(None),
        }
    }

    pub(super) fn wait_needed(&self, last: Option<Instant>, now: Instant) -> Duration {
        last.map_or(Duration::ZERO, |last| {
            (last + self.interval).saturating_duration_since(now)
        })
    }

    pub(super) fn run<T>(&self, d: &dyn Discord, call: impl FnOnce() -> T) -> T {
        let mut last = self
            .last_start
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let wait = self.wait_needed(*last, d.now());
        if !wait.is_zero() {
            d.sleep(wait);
        }
        *last = Some(d.now());
        call()
    }
}

pub(super) struct App {
    pub search_gate: Throttle,
    pub send_gate: Mutex<SendGate>,
    pub relay: Arc<Relay>,
    pub relay_pending: AtomicBool,
    pub members_running: AtomicBool,
}

impl App {
    pub(super) fn new() -> Self {
        Self::with_intervals(SEARCH_INTERVAL, FLUSH_INTERVAL, RELAY_SEND_INTERVAL)
    }

    pub(super) fn with_intervals(search: Duration, flush: Duration, relay_send: Duration) -> Self {
        Self {
            search_gate: Throttle::new(search),
            send_gate: Mutex::new(SendGate::default()),
            relay: Arc::new(Relay::new(flush, relay_send)),
            relay_pending: AtomicBool::new(false),
            members_running: AtomicBool::new(false),
        }
    }
}

fn allowed_methods(path: &str) -> &'static [&'static str] {
    match path {
        "/send" => &["POST"],
        "/relay" => &["GET", "POST", "DELETE"],
        _ => &["GET"],
    }
}

fn into_reply(result: Result<Value, ApiError>) -> Reply {
    match result {
        Ok(body) => Reply::ok(body),
        Err(error) => Reply::error(error.status, &error.message),
    }
}

fn require<'a>(request: &'a Request, name: &str, message: &str) -> Result<&'a str, Reply> {
    request
        .param(name)
        .ok_or_else(|| Reply::error(400, message))
}

pub(super) fn json_body(request: &Request) -> Result<Value, ApiError> {
    let content_type = request
        .headers
        .get("content-type")
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase());
    if content_type.as_deref() != Some("application/json") {
        return Err(ApiError::new(415, "Content-Type must be application/json"));
    }
    match &request.body {
        Body::TooLarge => Err(ApiError::new(413, "Request body is too large")),
        Body::Bytes(bytes) => {
            serde_json::from_slice(bytes).map_err(|_| ApiError::new(400, "Body must be valid JSON"))
        }
    }
}

pub(super) fn route(app: &App, discord: &Arc<dyn Discord>, port: u16, request: &Request) -> Reply {
    let d = discord.as_ref();
    let host = request.headers.get("host").map(String::as_str);
    if host != Some(&format!("127.0.0.1:{port}")) && host != Some(&format!("localhost:{port}")) {
        return Reply::error(403, "Forbidden host");
    }
    if request.headers.contains_key("origin") {
        return Reply::error(403, "Requests with an Origin header are not allowed");
    }

    let allowed = allowed_methods(&request.path);
    if !allowed.contains(&request.method.as_str()) {
        return Reply::error(
            405,
            &format!("Method not allowed, use {}", allowed.join(", ")),
        );
    }

    let gated =
        |call: &dyn Fn() -> Result<Value, ApiError>| into_reply(app.search_gate.run(d, call));

    match request.path.as_str() {
        "/guilds" => into_reply(reads::guilds(d)),
        "/channels" => match require(request, "guild", "Missing guild") {
            Ok(guild) => into_reply(reads::channels(d, guild)),
            Err(reply) => reply,
        },
        "/members" => match require(request, "guild", "Missing guild") {
            Ok(guild) => into_reply(reads::members(app, d, guild)),
            Err(reply) => reply,
        },
        "/dms" => into_reply(reads::dms(d)),
        "/search" => {
            if request.param("guild").is_none() && request.param("channel").is_none() {
                return Reply::error(400, "Missing guild, or a DM channel");
            }
            gated(&|| search::search(d, request))
        }
        "/messages" => match require(request, "channel", "Missing channel") {
            Ok(_) => gated(&|| search::messages(d, request)),
            Err(reply) => reply,
        },
        "/pins" => match require(request, "channel", "Missing channel") {
            Ok(channel) => gated(&|| search::pins(d, channel)),
            Err(reply) => reply,
        },
        "/threads" => match require(request, "channel", "Missing channel") {
            Ok(channel) => gated(&|| search::threads(d, channel, request.param("offset"))),
            Err(reply) => reply,
        },
        "/send" => into_reply(send::handle(app, d, request)),
        "/relay" => into_reply(relay::handle(app, discord, request)),
        _ => Reply::error(404, "Unknown endpoint"),
    }
}
