use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde_json::{json, Value};

use super::websocket::WebSocket;

const PLAYER_FILTER: &str = include_str!("player_filter.js");
const RECOVER_EMBED: &str = include_str!("recover_embed.js");
const RETRY_DELAY: Duration = Duration::from_secs(2);
const HOST: &str = "127.0.0.1";

pub(super) fn run(port: u16) {
    loop {
        if let Err(e) = serve(port) {
            log::debug!("cef_embed: devtools session ended: {e}");
        }
        std::thread::sleep(RETRY_DELAY);
    }
}

fn serve(port: u16) -> io::Result<()> {
    let version = fetch_version(port)?;
    let socket_url = version
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .ok_or(io::ErrorKind::InvalidData)?;
    let path = socket_path(socket_url).ok_or(io::ErrorKind::InvalidData)?;
    let stream = TcpStream::connect((HOST, port))?;
    let mut session = Session {
        ws: WebSocket::connect(stream, &format!("{HOST}:{port}"), path)?,
        next_id: 0,
    };
    log::info!("cef_embed: attached to the embedded browser on port {port}");
    session.auto_attach(None)?;
    loop {
        let message: Value = serde_json::from_str(&session.ws.read_text()?)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if message.get("method").and_then(Value::as_str) == Some("Target.attachedToTarget") {
            session.on_attached(&message["params"])?;
        }
    }
}

fn fetch_version(port: u16) -> io::Result<Value> {
    let mut stream = TcpStream::connect((HOST, port))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(
        stream,
        "GET /json/version HTTP/1.1\r\nHost: {HOST}:{port}\r\nConnection: close\r\n\r\n"
    )?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .ok_or(io::ErrorKind::InvalidData)?;
    serde_json::from_str(body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn socket_path(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("ws://")?;
    rest.find('/').map(|i| &rest[i..])
}

fn is_youtube_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    ["youtube.com", "youtube-nocookie.com"]
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

fn wants_script(target_type: &str, url: &str) -> bool {
    is_youtube_url(url) || (target_type == "iframe" && (url.is_empty() || url == "about:blank"))
}

fn embed_script() -> Option<String> {
    let options = super::options();
    let mut parts = Vec::new();
    if options.block_ads {
        parts.push(PLAYER_FILTER);
    }
    if options.fix_blocked_embeds {
        parts.push(RECOVER_EMBED);
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}

struct Session {
    ws: WebSocket,
    next_id: u64,
}

impl Session {
    fn call(&mut self, method: &str, params: Value, session_id: Option<&str>) -> io::Result<()> {
        self.next_id += 1;
        let mut request = json!({ "id": self.next_id, "method": method, "params": params });
        if let Some(id) = session_id {
            request["sessionId"] = json!(id);
        }
        self.ws.send_text(&request.to_string())
    }

    fn auto_attach(&mut self, session_id: Option<&str>) -> io::Result<()> {
        self.call(
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true }),
            session_id,
        )
    }

    fn on_attached(&mut self, params: &Value) -> io::Result<()> {
        let Some(session_id) = params.get("sessionId").and_then(Value::as_str) else {
            return Ok(());
        };
        let info = &params["targetInfo"];
        let target_type = info.get("type").and_then(Value::as_str).unwrap_or("");
        let url = info.get("url").and_then(Value::as_str).unwrap_or("");
        if matches!(target_type, "page" | "iframe") {
            self.auto_attach(Some(session_id))?;
            if wants_script(target_type, url) {
                if let Some(source) = embed_script() {
                    self.call(
                        "Page.addScriptToEvaluateOnNewDocument",
                        json!({ "source": source }),
                        Some(session_id),
                    )?;
                }
            }
        }
        if params.get("waitingForDebugger").and_then(Value::as_bool) == Some(true) {
            self.call("Runtime.runIfWaitingForDebugger", json!({}), Some(session_id))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_hosts_are_recognised() {
        assert!(is_youtube_url("https://www.youtube.com/embed/abcdefghijk"));
        assert!(is_youtube_url("https://www.youtube-nocookie.com/embed/abcdefghijk"));
        assert!(!is_youtube_url("https://www.youtube.com.evil.example/embed/x"));
        assert!(!is_youtube_url("https://discord.com/embed/x"));
        assert!(!is_youtube_url("http://www.youtube.com/"));
    }

    #[test]
    fn blank_frames_are_covered_but_other_pages_are_not() {
        assert!(wants_script("iframe", ""));
        assert!(wants_script("iframe", "about:blank"));
        assert!(!wants_script("page", "about:blank"));
        assert!(!wants_script("iframe", "https://discordsays.com/x"));
    }

    #[test]
    fn socket_path_is_split_from_the_authority() {
        assert_eq!(
            socket_path("ws://127.0.0.1:9333/devtools/browser/abc"),
            Some("/devtools/browser/abc")
        );
        assert_eq!(socket_path("wss://x/y"), None);
    }
}
