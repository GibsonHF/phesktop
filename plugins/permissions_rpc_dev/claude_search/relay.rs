use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::plugins::api::actions::{Method, ToastKind};

use super::discord::{rest_get, rest_json, ApiError, Discord};
use super::format::{assert_snowflake, iso_timestamp};
use super::http::Request;
use super::relay_format::{format_relay_message, split_into_chunks, AuthorColors};
use super::router::{json_body, App, FlagGuard};
use super::send::describe_channel;

const MAX_CONSECUTIVE_FAILURES: u32 = 3;
const BACKLOG_LIMIT: &str = "100";

struct ActiveRelay {
    generation: u64,
    source: String,
    destination: String,
    started_at_ms: u64,
    forwarded_count: u64,
    last_forwarded_ms: Option<u64>,
    buffer: Vec<String>,
    failures: u32,
    flushing: bool,
}

#[derive(Default)]
struct RelayState {
    active: Option<ActiveRelay>,
    colors: AuthorColors,
}

pub(super) struct Relay {
    state: Mutex<RelayState>,
    wake: Condvar,
    next_generation: AtomicU64,
    flush_interval: Duration,
    send_interval: Duration,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

impl Relay {
    pub(super) fn new(flush_interval: Duration, send_interval: Duration) -> Self {
        Self {
            state: Mutex::new(RelayState::default()),
            wake: Condvar::new(),
            next_generation: AtomicU64::new(1),
            flush_interval,
            send_interval,
        }
    }

    fn lock(&self) -> MutexGuard<'_, RelayState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(super) fn current_generation(&self) -> Option<u64> {
        self.lock().active.as_ref().map(|relay| relay.generation)
    }

    fn is_current(&self, generation: u64) -> bool {
        self.lock()
            .active
            .as_ref()
            .is_some_and(|relay| relay.generation == generation)
    }

    pub(super) fn start(self: &Arc<Self>, d: &Arc<dyn Discord>, source: &str, destination: &str) {
        self.stop();
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        self.lock().active = Some(ActiveRelay {
            generation,
            source: source.to_owned(),
            destination: destination.to_owned(),
            started_at_ms: now_ms(),
            forwarded_count: 0,
            last_forwarded_ms: None,
            buffer: Vec::new(),
            failures: 0,
            flushing: false,
        });

        let relay = Arc::clone(self);
        let discord = Arc::clone(d);
        let spawned = thread::Builder::new()
            .name("phencord-claude-search-relay".to_owned())
            .spawn(move || relay.run_flusher(generation, discord.as_ref()));
        if spawned.is_err() {
            self.stop();
        }
    }

    pub(super) fn stop(&self) -> bool {
        let stopped = self.lock().active.take().is_some();
        self.wake.notify_all();
        stopped
    }

    pub(super) fn queue(&self, message: &Value) {
        let mut state = self.lock();
        let RelayState { active, colors } = &mut *state;
        let Some(relay) = active else {
            return;
        };
        let channel_id = message["channel_id"].as_str();
        if channel_id != Some(relay.source.as_str())
            || channel_id == Some(relay.destination.as_str())
        {
            return;
        }
        relay.buffer.push(format_relay_message(message, colors));
    }

    pub(super) fn status(&self) -> Value {
        let state = self.lock();
        let Some(relay) = &state.active else {
            return json!({ "active": false });
        };
        let mut out = Map::new();
        out.insert("active".into(), json!(true));
        out.insert("source".into(), json!(relay.source));
        out.insert("destination".into(), json!(relay.destination));
        out.insert(
            "startedAt".into(),
            json!(iso_timestamp(relay.started_at_ms)),
        );
        out.insert("forwardedCount".into(), json!(relay.forwarded_count));
        if let Some(forwarded) = relay.last_forwarded_ms {
            out.insert("lastForwardedAt".into(), json!(iso_timestamp(forwarded)));
        }
        Value::Object(out)
    }

    fn run_flusher(&self, generation: u64, d: &dyn Discord) {
        loop {
            {
                let state = self.lock();
                let (state, _) = self
                    .wake
                    .wait_timeout_while(state, self.flush_interval, |state| {
                        state
                            .active
                            .as_ref()
                            .is_some_and(|relay| relay.generation == generation)
                    })
                    .unwrap_or_else(PoisonError::into_inner);
                if state
                    .active
                    .as_ref()
                    .is_none_or(|relay| relay.generation != generation)
                {
                    return;
                }
            }
            self.flush(generation, d);
        }
    }

    pub(super) fn flush(&self, generation: u64, d: &dyn Discord) {
        let (destination, chunks) = {
            let mut state = self.lock();
            let Some(relay) = state.active.as_mut().filter(|r| r.generation == generation) else {
                return;
            };
            if relay.flushing || relay.buffer.is_empty() {
                return;
            }
            relay.flushing = true;
            (
                relay.destination.clone(),
                split_into_chunks(&std::mem::take(&mut relay.buffer)),
            )
        };

        let mut sent = 0;
        let mut failed = false;
        for chunk in &chunks {
            if sent > 0 {
                d.sleep(self.send_interval);
            }
            if !self.is_current(generation) {
                return;
            }
            let delivered = rest_json(
                d,
                Method::Post,
                &format!("/channels/{destination}/messages"),
                Some(json!({ "content": chunk })),
            )
            .is_ok_and(|(_, body)| body["id"].as_str().is_some());
            if !delivered {
                failed = true;
                break;
            }
            sent += 1;
            let mut state = self.lock();
            if let Some(relay) = state.active.as_mut().filter(|r| r.generation == generation) {
                relay.forwarded_count += 1;
                relay.last_forwarded_ms = Some(now_ms());
            }
        }

        let mut state = self.lock();
        let Some(relay) = state.active.as_mut().filter(|r| r.generation == generation) else {
            return;
        };
        relay.flushing = false;
        if !failed {
            relay.failures = 0;
            return;
        }
        relay.buffer.splice(0..0, chunks[sent..].iter().cloned());
        relay.failures += 1;
        if relay.failures >= MAX_CONSECUTIVE_FAILURES {
            state.active = None;
            drop(state);
            self.wake.notify_all();
            d.toast(
                &format!("Relay stopped after {MAX_CONSECUTIVE_FAILURES} failed sends"),
                ToastKind::Error,
            );
        }
    }
}

struct RelayBody {
    source: String,
    destination: String,
    after: Option<String>,
}

fn parse_relay_body(request: &Request) -> Result<RelayBody, ApiError> {
    let body = json_body(request)?;
    let invalid = || {
        ApiError::new(
            400,
            "Body must be { source: string, destination: string, after?: string }",
        )
    };
    let (Some(source), Some(destination)) = (body["source"].as_str(), body["destination"].as_str())
    else {
        return Err(invalid());
    };
    let after = match body.get("after") {
        None => None,
        Some(Value::String(after)) => Some(after.clone()),
        Some(_) => return Err(invalid()),
    };
    Ok(RelayBody {
        source: source.to_owned(),
        destination: destination.to_owned(),
        after,
    })
}

fn start_relay(app: &App, d: &Arc<dyn Discord>, request: &Request) -> Result<Value, ApiError> {
    let RelayBody {
        source,
        destination,
        after,
    } = parse_relay_body(request)?;
    let Some(_pending) = FlagGuard::acquire(&app.relay_pending) else {
        return Err(ApiError::new(409, "Another relay is waiting for approval"));
    };

    assert_snowflake(Some(&source), "source")?;
    assert_snowflake(Some(&destination), "destination")?;
    let after = after.filter(|after| !after.is_empty());
    if after.is_some() {
        assert_snowflake(after.as_deref(), "after")?;
    }
    if source == destination {
        return Err(ApiError::new(
            500,
            "Source and destination must be different channels",
        ));
    }

    let unknown = || ApiError::new(500, "Unknown channel, the client has not loaded it");
    let ids: Vec<u64> = [&source, &destination]
        .iter()
        .filter_map(|id| id.parse().ok())
        .collect();
    let mut channels = d.channels(&ids)?;
    let source_info = source
        .parse()
        .ok()
        .and_then(|id| channels.remove(&id))
        .ok_or_else(unknown)?;
    let destination_info = destination
        .parse()
        .ok()
        .and_then(|id| channels.remove(&id))
        .ok_or_else(unknown)?;
    if !destination_info.is_private() {
        return Err(ApiError::new(
            500,
            "Relay destination must be a direct message or group DM",
        ));
    }

    let text = format!(
        "Claude wants to start a relay.\n\nFrom: {}\nTo: {}\n\nNew messages from the source are forwarded to the destination about once a minute until the relay is stopped.\n\nStart it?",
        describe_channel(&source_info),
        describe_channel(&destination_info)
    );
    if !d.confirm(&text)? {
        return Ok(json!({ "started": false, "reason": "cancelled" }));
    }

    let backlog: Vec<Value> = match &after {
        Some(after) => {
            let (_, body) = rest_get(
                d.as_ref(),
                &format!("/channels/{source}/messages"),
                &[("after", Some(after)), ("limit", Some(BACKLOG_LIMIT))],
            )?;
            body.as_array().cloned().unwrap_or_default()
        }
        None => Vec::new(),
    };

    app.relay.start(d, &source, &destination);
    for message in backlog.iter().rev() {
        app.relay.queue(message);
    }
    d.toast(
        "Relay started. Claude can stop it with DELETE /relay.",
        ToastKind::Success,
    );
    Ok(json!({ "started": true }))
}

pub(super) fn handle(
    app: &App,
    d: &Arc<dyn Discord>,
    request: &Request,
) -> Result<Value, ApiError> {
    match request.method.as_str() {
        "POST" => start_relay(app, d, request),
        "DELETE" => Ok(json!({ "stopped": app.relay.stop() })),
        _ => Ok(app.relay.status()),
    }
}
