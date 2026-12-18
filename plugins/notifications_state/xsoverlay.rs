//! XSOverlay burst rate-limiter, UDP worker, and plugin implementation.

use std::collections::{HashSet, VecDeque};
use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::Value;

use crate::plugins::api::{NativePlugin, PluginContext, PluginSpec};

use super::one_ping_per_dm::{infer_dm_kind_from_message, DmChannelKind};
use super::one_ping_per_dm_state::json_u64;
use super::xsoverlay_payload::{
    build_xsoverlay_notification, XsOverlayEndpoint, XsOverlayEventKind, XsOverlayInput,
    XsOverlayPayload, XSOVERLAY_SPEC,
};
#[cfg(not(test))]
use super::xsoverlay_payload::encode_xsoverlay_udp_json;

const MAX_XSOVERLAY_BURST: usize = 5;
const XSOVERLAY_BURST_WINDOW_MS: u64 = 2_000;
const XSOVERLAY_HISTORY_MAX_AGE_MS: u64 = 60_000;
const MAX_XSOVERLAY_SEEN_IDS: usize = 256;

#[cfg(not(test))]
struct XsOverlayUdpWorker {
    tx: std::sync::mpsc::SyncSender<(XsOverlayEndpoint, String)>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(not(test))]
static XSOVERLAY_UDP_WORKER: LazyLock<Mutex<Option<XsOverlayUdpWorker>>> =
    LazyLock::new(|| Mutex::new(None));

#[cfg(not(test))]
fn start_xsoverlay_udp_worker_if_needed() {
    let mut guard = XSOVERLAY_UDP_WORKER
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if guard.is_some() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel::<(XsOverlayEndpoint, String)>(64);
    let handle = std::thread::Builder::new()
        .name("phencord-xsoverlay-udp".to_owned())
        .spawn(move || {
            let mut udp: Option<std::net::UdpSocket> = None;
            while let Ok((endpoint, json)) = rx.recv() {
                match endpoint {
                    XsOverlayEndpoint::Udp { host, port } => {
                        if udp.is_none() {
                            udp = std::net::UdpSocket::bind("127.0.0.1:0").ok();
                            if let Some(sock) = &udp {
                                let _ = sock.set_nonblocking(true);
                            }
                        }
                        if let Some(sock) = &udp {
                            let _ = sock.send_to(json.as_bytes(), (host, port));
                        }
                    }
                    XsOverlayEndpoint::WebSocket { url } => {
                        if let Err(e) = super::xsoverlay_ws::send_notification(&url, &json) {
                            log::debug!("XSOverlay WebSocket send failed: {e}");
                        }
                    }
                }
            }
        })
        .ok();
    if handle.is_some() {
        *guard = Some(XsOverlayUdpWorker { tx, handle });
    }
}

#[cfg(not(test))]
fn stop_xsoverlay_udp_worker() {
    let worker = XSOVERLAY_UDP_WORKER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(XsOverlayUdpWorker { tx, handle }) = worker {
        drop(tx);
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

#[cfg(not(test))]
fn enqueue_xsoverlay_udp(endpoint: &XsOverlayEndpoint, payload: &XsOverlayPayload) {
    let Some(json) = encode_xsoverlay_udp_json(payload) else {
        return;
    };
    start_xsoverlay_udp_worker_if_needed();
    let guard = XSOVERLAY_UDP_WORKER
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(worker) = guard.as_ref() {
        // Bounded non-blocking enqueue onto the dedicated UDP worker so Discord's message parser
        // thread never synchronously opens/binds a socket or performs network syscalls.
        let _ = worker.tx.try_send((endpoint.clone(), json));
    }
}

#[derive(Default)]
struct XsOverlayGateState {
    recent_send_ms: VecDeque<u64>,
    seen_ids: HashSet<String>,
    seen_order: VecDeque<String>,
}

impl XsOverlayGateState {
    fn allow_and_record(&mut self, msg_id: Option<&str>, now_ms: u64) -> bool {
        if let Some(id) = msg_id.filter(|s| !s.is_empty()) {
            if self.seen_ids.contains(id) {
                return false;
            }
            if let Some(sf_ms) = crate::plugins::api::snowflake_timestamp_ms(id) {
                if now_ms.saturating_sub(sf_ms) > XSOVERLAY_HISTORY_MAX_AGE_MS {
                    return false;
                }
            }
        }
        while let Some(&front) = self.recent_send_ms.front() {
            if now_ms.saturating_sub(front) > XSOVERLAY_BURST_WINDOW_MS {
                self.recent_send_ms.pop_front();
            } else {
                break;
            }
        }
        if self.recent_send_ms.len() >= MAX_XSOVERLAY_BURST {
            return false;
        }
        self.recent_send_ms.push_back(now_ms);
        if let Some(id) = msg_id.filter(|s| !s.is_empty()) {
            while self.seen_ids.len() >= MAX_XSOVERLAY_SEEN_IDS {
                if let Some(oldest) = self.seen_order.pop_front() {
                    self.seen_ids.remove(&oldest);
                } else {
                    break;
                }
            }
            self.seen_order.push_back(id.to_owned());
            self.seen_ids.insert(id.to_owned());
        }
        true
    }

    fn clear(&mut self) {
        self.recent_send_ms.clear();
        self.seen_ids.clear();
        self.seen_order.clear();
    }
}

static XSOVERLAY_GATE: LazyLock<Mutex<XsOverlayGateState>> =
    LazyLock::new(|| Mutex::new(XsOverlayGateState::default()));

static XSOVERLAY_LAST_PAYLOAD: LazyLock<Mutex<Option<(XsOverlayEndpoint, XsOverlayPayload)>>> =
    LazyLock::new(|| Mutex::new(None));

fn current_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

/// Returns the most recently formatted XSOverlay notification payload, if any.
pub fn xsoverlay_last_payload() -> Option<(XsOverlayEndpoint, XsOverlayPayload)> {
    XSOVERLAY_LAST_PAYLOAD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Message text plus placeholders for attachments, stickers and embeds, so messages without text
/// still reach XSOverlay.
fn message_text(msg: &Value) -> String {
    let content = msg
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let mut parts = Vec::new();
    if !content.is_empty() {
        parts.push(content.to_owned());
    }
    for a in msg
        .get("attachments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = a.get("filename").and_then(Value::as_str).unwrap_or("file");
        let image = a
            .get("content_type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.starts_with("image"));
        parts.push(if image {
            format!("[image: {name}]")
        } else {
            format!("[attachment: {name}]")
        });
    }
    let has = |key: &str| {
        msg.get(key)
            .and_then(Value::as_array)
            .is_some_and(|items| !items.is_empty())
    };
    if has("sticker_items") || has("stickers") {
        parts.push("[sticker]".to_owned());
    }
    if parts.is_empty() && has("embeds") {
        parts.push("[embed]".to_owned());
    }
    parts.join(" ")
}

pub(super) struct XsOverlayPlugin;

impl NativePlugin for XsOverlayPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &XSOVERLAY_SPEC
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        #[cfg(not(test))]
        stop_xsoverlay_udp_worker();
        *XSOVERLAY_LAST_PAYLOAD
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        XSOVERLAY_GATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    fn on_incoming_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        let content = message_text(msg);
        if content.is_empty() {
            return false;
        }
        let author = msg.get("author");
        let me = crate::plugins::api::current_user_id();
        let is_self = msg
            .get("is_self")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || author
                .and_then(|a| a.get("is_self"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
            || (me.is_some() && author.and_then(|a| json_u64(a.get("id"))) == me);
        if is_self {
            return false;
        }

        let is_bot = author
            .and_then(|a| a.get("bot"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let title = author
            .and_then(|a| {
                a.get("global_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        a.get("username")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
            })
            .unwrap_or("Discord")
            .to_owned();

        let kind = match infer_dm_kind_from_message(msg) {
            DmChannelKind::GuildChannel => XsOverlayEventKind::ServerMessage,
            DmChannelKind::UserDm => XsOverlayEventKind::DirectMessage,
            DmChannelKind::GroupDm => XsOverlayEventKind::GroupDm,
        };

        let input = XsOverlayInput {
            kind,
            title,
            content,
            is_bot,
            icon_base64: None,
        };

        // Messages the settings filter out do not use up the burst limit.
        let Some((endpoint, payload)) = build_xsoverlay_notification(&input, ctx) else {
            return false;
        };
        let msg_id = msg.get("id").and_then(Value::as_str);
        let allowed = XSOVERLAY_GATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allow_and_record(msg_id, current_unix_ms());
        if !allowed {
            return false;
        }
        #[cfg(not(test))]
        enqueue_xsoverlay_udp(&endpoint, &payload);
        *XSOVERLAY_LAST_PAYLOAD
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((endpoint, payload));

        false
    }
}
