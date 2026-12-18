//! Minimal WebSocket client for XSOverlay's local API (`ws://127.0.0.1:<port>`): one connection
//! and one text frame per notification, nothing is read after the handshake.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TIMEOUT: Duration = Duration::from_millis(500);
const MAX_HANDSHAKE_RESPONSE: usize = 4096;

/// XSOverlay API command that shows `notification_json` (an `XsOverlayPayload` as JSON).
pub(super) fn notification_command(notification_json: &str) -> String {
    serde_json::json!({
        "sender": "Phencord",
        "target": "xsoverlay",
        "command": "SendNotification",
        "jsonData": notification_json,
        "rawData": null,
    })
    .to_string()
}

/// Splits `ws://host:port/path` into the socket address and the request path.
pub(super) fn parse_ws_url(url: &str) -> Option<(SocketAddr, &str)> {
    let rest = url.strip_prefix("ws://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    Some((authority.parse().ok()?, path))
}

pub(super) fn handshake_request(addr: &SocketAddr, path: &str) -> String {
    format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    )
}

/// One final text frame, masked as every client frame must be.
pub(super) fn text_frame(payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x81);
    match payload.len() {
        n if n < 126 => frame.push(0x80 | n as u8),
        n if n <= usize::from(u16::MAX) => {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(&mask);
    frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    frame
}

/// Close frame with status 1000 (normal closure), masked.
fn close_frame(mask: [u8; 4]) -> [u8; 8] {
    let [hi, lo] = 1000u16.to_be_bytes();
    [
        0x88,
        0x82,
        mask[0],
        mask[1],
        mask[2],
        mask[3],
        hi ^ mask[0],
        lo ^ mask[1],
    ]
}

pub(super) fn is_switching_protocols(head: &[u8]) -> bool {
    head.starts_with(b"HTTP/1.1 101")
}

fn mask_key() -> [u8; 4] {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0x5a5a_5a5a)
        .to_le_bytes()
}

/// Shows one notification in XSOverlay. Fails quickly when XSOverlay is not running.
pub(super) fn send_notification(url: &str, notification_json: &str) -> io::Result<()> {
    let (addr, path) = parse_ws_url(url)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a ws:// address"))?;
    let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.write_all(handshake_request(&addr, path).as_bytes())?;
    let mut head = Vec::new();
    let mut buf = [0u8; 512];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf)?;
        if n == 0 || head.len() + n > MAX_HANDSHAKE_RESPONSE {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        head.extend_from_slice(&buf[..n]);
    }
    if !is_switching_protocols(&head) {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "no WebSocket upgrade",
        ));
    }
    let mask = mask_key();
    let command = notification_command(notification_json);
    stream.write_all(&text_frame(command.as_bytes(), mask))?;
    stream.write_all(&close_frame(mask))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use super::*;

    fn read_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).expect("frame head");
        assert_eq!(head[1] & 0x80, 0x80, "client frames are masked");
        let len = match head[1] & 0x7f {
            126 => {
                let mut ext = [0u8; 2];
                stream.read_exact(&mut ext).expect("length");
                usize::from(u16::from_be_bytes(ext))
            }
            127 => {
                let mut ext = [0u8; 8];
                stream.read_exact(&mut ext).expect("length");
                u64::from_be_bytes(ext) as usize
            }
            n => usize::from(n),
        };
        let mut mask = [0u8; 4];
        stream.read_exact(&mut mask).expect("mask");
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).expect("payload");
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        (head[0], payload)
    }

    #[test]
    fn sends_one_notification_command_over_a_websocket() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = Vec::new();
            let mut buf = [0u8; 256];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).expect("request");
                assert!(n > 0, "handshake cut short");
                request.extend_from_slice(&buf[..n]);
            }
            stream
                .write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                      Connection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
                )
                .expect("reply");
            let text = read_frame(&mut stream);
            let close = read_frame(&mut stream);
            (String::from_utf8(request).expect("utf8"), text, close)
        });

        let notification = format!("{{\"title\":\"{}\"}}", "x".repeat(300));
        let url = format!("ws://127.0.0.1:{port}/?client=Phencord");
        send_notification(&url, &notification).expect("send");
        let (request, (text_op, text), (close_op, close)) = server.join().expect("server");

        assert!(request.starts_with("GET /?client=Phencord HTTP/1.1\r\n"));
        assert!(request.contains("Upgrade: websocket\r\n"));
        assert!(request.contains("Sec-WebSocket-Version: 13\r\n"));
        assert_eq!(text_op, 0x81);
        let command: serde_json::Value = serde_json::from_slice(&text).expect("json");
        assert_eq!(command["command"], "SendNotification");
        assert_eq!(command["target"], "xsoverlay");
        assert_eq!(command["jsonData"], notification.as_str());
        assert_eq!(close_op, 0x88);
        assert_eq!(close, 1000u16.to_be_bytes());
    }

    #[test]
    fn short_frames_are_masked_too() {
        let mask = [1, 2, 3, 4];
        assert_eq!(
            text_frame(b"hi", mask),
            [0x81, 0x82, 1, 2, 3, 4, b'h' ^ 1, b'i' ^ 2]
        );
    }

    #[test]
    fn refuses_servers_that_do_not_upgrade_and_bad_addresses() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\n\r\n");
        });
        let url = format!("ws://127.0.0.1:{port}/");
        assert!(send_notification(&url, "{}").is_err());
        server.join().expect("server");

        assert!(send_notification("http://127.0.0.1:1/", "{}").is_err());
        assert_eq!(
            parse_ws_url("ws://127.0.0.1:42070"),
            Some((SocketAddr::from(([127, 0, 0, 1], 42070)), "/"))
        );
    }
}
