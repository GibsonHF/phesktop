use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;

use super::discord::Discord;
use super::format::percent_decode;
use super::router::{self, App};

pub(super) const MAX_BODY_BYTES: usize = 8192;
const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 100;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(10);
const ACCEPT_POLL: Duration = Duration::from_millis(50);
pub(super) const MAX_CONNECTIONS: usize = 16;

#[derive(Debug, PartialEq)]
pub(super) enum Body {
    Bytes(Vec<u8>),
    TooLarge,
}

#[derive(Debug)]
pub(super) struct Request {
    pub method: String,
    pub path: String,
    pub params: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Body,
}

impl Request {
    pub(super) fn param(&self, name: &str) -> Option<&str> {
        self.params
            .get(name)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Reply {
    pub status: u16,
    pub body: Value,
}

impl Reply {
    pub(super) fn ok(body: Value) -> Self {
        Self { status: 200, body }
    }

    pub(super) fn error(status: u16, message: &str) -> Self {
        Self {
            status,
            body: serde_json::json!({ "error": message }),
        }
    }
}

fn parse_query(query: &str) -> HashMap<String, String> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(key), percent_decode(value))
        })
        .collect()
}

fn read_head_line(reader: &mut impl BufRead, used: &mut usize) -> io::Result<String> {
    let mut line = String::new();
    *used += reader
        .by_ref()
        .take(MAX_HEAD_BYTES as u64)
        .read_line(&mut line)?;
    if *used > MAX_HEAD_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "head too large"));
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

pub(super) fn parse_request(reader: &mut impl BufRead) -> io::Result<Request> {
    let invalid = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
    let mut used = 0;
    let request_line = read_head_line(reader, &mut used)?;
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return Err(invalid("malformed request line"));
    };

    let mut headers = HashMap::new();
    loop {
        let line = read_head_line(reader, &mut used)?;
        if line.is_empty() {
            break;
        }
        if headers.len() >= MAX_HEADERS {
            return Err(invalid("too many headers"));
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| invalid("malformed header"))?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
    }

    let length: usize = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let body = if length > MAX_BODY_BYTES {
        Body::TooLarge
    } else {
        let mut bytes = vec![0; length];
        reader.read_exact(&mut bytes)?;
        Body::Bytes(bytes)
    };

    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    Ok(Request {
        method: method.to_owned(),
        path: path.to_owned(),
        params: parse_query(query),
        headers,
        body,
    })
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        _ => "Internal Server Error",
    }
}

pub(super) fn render_response(reply: &Reply) -> Vec<u8> {
    let body = reply.body.to_string();
    format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        reply.status,
        reason(reply.status),
        body.len()
    )
    .into_bytes()
}

fn handle_connection(stream: TcpStream, port: u16, app: &App, discord: &Arc<dyn Discord>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let reply = match parse_request(&mut BufReader::new(read_half)) {
        Ok(request) => router::route(app, discord, port, &request),
        Err(_) => Reply::error(400, "Malformed request"),
    };
    let mut stream = stream;
    let _ = stream.write_all(&render_response(&reply));
    let _ = stream.flush();
}

fn reject_busy(mut stream: TcpStream) {
    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
    let reply = Reply::error(429, "Too many open connections");
    let _ = stream.write_all(&render_response(&reply));
}

pub(super) struct ServerHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub addr: SocketAddr,
}

impl ServerHandle {
    pub(super) fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) fn start(
    port: u16,
    app: Arc<App>,
    discord: Arc<dyn Discord>,
) -> io::Result<ServerHandle> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let open_connections = Arc::new(AtomicUsize::new(0));
    let thread = thread::Builder::new()
        .name("phencord-claude-search".to_owned())
        .spawn(move || {
            while !thread_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if open_connections.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                            open_connections.fetch_sub(1, Ordering::AcqRel);
                            reject_busy(stream);
                            continue;
                        }
                        let app = Arc::clone(&app);
                        let discord = Arc::clone(&discord);
                        let open = Arc::clone(&open_connections);
                        let spawned = thread::Builder::new()
                            .name("phencord-claude-search-conn".to_owned())
                            .spawn(move || {
                                handle_connection(stream, addr.port(), &app, &discord);
                                open.fetch_sub(1, Ordering::AcqRel);
                            });
                        if spawned.is_err() {
                            open_connections.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(ACCEPT_POLL);
                    }
                    Err(error) => {
                        log::warn!("claudeSearch: accept failed: {error}");
                        thread::sleep(ACCEPT_POLL);
                    }
                }
            }
        })?;
    Ok(ServerHandle {
        stop,
        thread: Some(thread),
        addr,
    })
}
