//! Discord Local RPC IPC wire-frame encoding, activity payload conversion, and OS socket transport.

use std::io::{self, ErrorKind};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::transport::{CancelSignal, ConnectError, RpcEndpoint, RpcTimeouts, Transport};

const IPC_OP_HANDSHAKE: u32 = 0;
pub(super) const IPC_OP_FRAME: u32 = 1;
pub(super) const IPC_OP_CLOSE: u32 = 2;
const IPC_OP_PING: u32 = 3;
pub(super) const MAX_IPC_FRAME_BYTES: usize = 256 * 1024;

/// Discord's refusal in a reply frame: a `CLOSE` frame (unknown application, signed out) or an
/// `ERROR` event (an activity field Discord does not accept). `None` for any other reply.
pub fn reply_error(op: u32, body: &[u8]) -> Option<String> {
    let reply: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let data = if op == IPC_OP_CLOSE {
        &reply
    } else if op == IPC_OP_FRAME && reply.get("evt").and_then(Value::as_str) == Some("ERROR") {
        reply.get("data").unwrap_or(&Value::Null)
    } else {
        return None;
    };
    let message = data
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("no reason given");
    Some(match data.get("code").and_then(Value::as_u64) {
        Some(code) => format!("{message} ({code})"),
        None => message.to_owned(),
    })
}

/// Encodes a Discord Local IPC wire frame: `[op: u32 LE][len: u32 LE][utf8 json]`.
pub fn encode_ipc_frame(op: u32, payload: &Value) -> Option<Vec<u8>> {
    let json_bytes = serde_json::to_vec(payload).ok()?;
    if json_bytes.len() > MAX_IPC_FRAME_BYTES {
        return None;
    }
    let mut frame = Vec::with_capacity(8 + json_bytes.len());
    frame.extend_from_slice(&op.to_le_bytes());
    frame.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    frame.extend_from_slice(&json_bytes);
    Some(frame)
}

/// Converts a Vencord/Phencord activity object into Discord Local RPC `SET_ACTIVITY` format.
///
/// Discord's local IPC `SET_ACTIVITY` expects `buttons: [{ "label": ..., "url": ... }]`
/// (instead of Gateway's split `buttons` + `metadata.button_urls`) and drops Gateway-only fields.
pub fn to_ipc_activity_payload(raw: &Value) -> Value {
    let Some(src) = raw.as_object() else {
        return raw.clone();
    };
    let mut out = serde_json::Map::new();
    for key in [
        "details",
        "state",
        "details_url",
        "state_url",
        "status_display_type",
        "timestamps",
        "assets",
        "party",
        "secrets",
        "instance",
        "type",
        "name",
    ] {
        if let Some(v) = src.get(key) {
            if !v.is_null() {
                out.insert(key.to_owned(), v.clone());
            }
        }
    }
    if let (Some(Value::Array(labels)), Some(Value::Array(urls))) = (
        src.get("buttons"),
        src.get("metadata").and_then(|m| m.get("button_urls")),
    ) {
        let mut btns = Vec::new();
        for (lbl, url) in labels.iter().zip(urls.iter()).take(2) {
            if let (Some(l), Some(u)) = (lbl.as_str(), url.as_str()) {
                if !l.is_empty() && (u.starts_with("https://") || u.starts_with("http://")) {
                    btns.push(json!({ "label": l, "url": u }));
                }
            }
        }
        if !btns.is_empty() {
            out.insert("buttons".to_owned(), Value::Array(btns));
        }
    }
    Value::Object(out)
}

/// Sends `SET_ACTIVITY` and returns Discord's reason when it rejected the activity.
pub(super) fn send_set_activity(
    conn: &mut IpcConn,
    activity: Option<&Value>,
    nonce: &mut u64,
    timeouts: &RpcTimeouts,
    cancel: &CancelSignal,
) -> io::Result<Option<String>> {
    *nonce = nonce.wrapping_add(1);
    let pid = std::process::id();
    let args = match activity {
        Some(act) => json!({ "pid": pid, "activity": act }),
        None => json!({ "pid": pid }),
    };
    let payload = json!({
        "cmd": "SET_ACTIVITY",
        "args": args,
        "nonce": format!("phencord-{nonce}"),
    });
    conn.write_frame(IPC_OP_FRAME, &payload, timeouts.write, cancel)?;
    let (op, body) = conn.read_frame(timeouts.set_activity_read, cancel)?;
    Ok(reply_error(op, &body))
}

pub(super) struct IpcConn(Transport);

impl IpcConn {
    pub(super) fn connect_endpoint(
        endpoint: &RpcEndpoint,
        timeout: Duration,
        cancel: &CancelSignal,
    ) -> io::Result<Self> {
        Ok(Self(Transport::connect(
            endpoint,
            Instant::now() + timeout,
            cancel,
        )?))
    }

    pub(super) fn connect_and_handshake(
        endpoint: &RpcEndpoint,
        app_id: &str,
        timeouts: &RpcTimeouts,
        cancel: &CancelSignal,
    ) -> Result<Self, ConnectError> {
        let mut conn = Self::connect_endpoint(endpoint, timeouts.connect, cancel)
            .map_err(|e| ConnectError::from_io(e, cancel))?;
        let hs = json!({ "v": 1, "client_id": app_id });
        conn.write_frame(IPC_OP_HANDSHAKE, &hs, timeouts.write, cancel)
            .map_err(|e| ConnectError::from_io(e, cancel))?;
        let (op, body) = conn
            .read_frame(timeouts.handshake_read, cancel)
            .map_err(|e| ConnectError::from_io(e, cancel))?;
        if let Some(reason) = reply_error(op, &body) {
            return Err(ConnectError::Refused(reason));
        }
        log::info!("rpc_ipc: connected to local Discord IPC (app_id={app_id})");
        Ok(conn)
    }

    /// Checks that Discord still answers on this connection (it closes it on sign-out).
    pub(super) fn ping(
        &mut self,
        timeouts: &RpcTimeouts,
        cancel: &CancelSignal,
    ) -> io::Result<()> {
        self.write_frame(IPC_OP_PING, &json!({}), timeouts.write, cancel)?;
        let (op, _) = self.read_frame(timeouts.ping_read, cancel)?;
        if op == IPC_OP_CLOSE {
            return Err(ErrorKind::ConnectionAborted.into());
        }
        Ok(())
    }

    /// Synchronously closes the underlying transport so Discord observes EOF immediately.
    pub(super) fn close(self) {
        self.0.close();
    }

    /// Best-effort clear-activity + `CLOSE` within a bounded budget, then closes the transport.
    pub(super) fn close_gracefully(mut self, nonce: &mut u64, close_timeout: Duration) {
        let deadline = Instant::now() + close_timeout;
        let fresh = CancelSignal::new();
        *nonce = nonce.wrapping_add(1);
        let payload = json!({
            "cmd": "SET_ACTIVITY",
            "args": { "pid": std::process::id() },
            "nonce": format!("phencord-{nonce}"),
        });
        if self
            .write_frame_until(IPC_OP_FRAME, &payload, deadline, &fresh)
            .is_ok()
        {
            let _ = self.read_frame_until(deadline, &fresh);
            if deadline
                .checked_duration_since(Instant::now())
                .is_some_and(|d| !d.is_zero())
            {
                let _ = self.write_frame_until(IPC_OP_CLOSE, &json!({}), deadline, &fresh);
            }
        }
        self.0.close();
    }

    pub(super) fn write_frame(
        &mut self,
        op: u32,
        payload: &Value,
        timeout: Duration,
        cancel: &CancelSignal,
    ) -> io::Result<()> {
        self.write_frame_until(op, payload, Instant::now() + timeout, cancel)
    }

    fn write_frame_until(
        &mut self,
        op: u32,
        payload: &Value,
        deadline: Instant,
        cancel: &CancelSignal,
    ) -> io::Result<()> {
        let bytes = encode_ipc_frame(op, payload)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "frame too large"))?;
        self.0.write_all_deadline(&bytes, deadline, cancel)
    }

    pub(super) fn read_frame(
        &mut self,
        timeout: Duration,
        cancel: &CancelSignal,
    ) -> io::Result<(u32, Vec<u8>)> {
        self.read_frame_until(Instant::now() + timeout, cancel)
    }

    fn read_frame_until(
        &mut self,
        deadline: Instant,
        cancel: &CancelSignal,
    ) -> io::Result<(u32, Vec<u8>)> {
        let mut hdr = [0u8; 8];
        self.0.read_exact_deadline(&mut hdr, deadline, cancel)?;
        let op = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
        if len > MAX_IPC_FRAME_BYTES {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "IPC response frame exceeded cap",
            ));
        }
        let mut body = vec![0u8; len];
        self.0.read_exact_deadline(&mut body, deadline, cancel)?;
        Ok((op, body))
    }
}
