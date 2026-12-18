use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;

const OP_CONTINUATION: u8 = 0x0;
const OP_TEXT: u8 = 0x1;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;
const MAX_MESSAGE: usize = 16 * 1024 * 1024;
const HANDSHAKE_KEY: &str = "cGhlbmNvcmQtY2VmLWVtYmVk";

pub(super) struct WebSocket {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl WebSocket {
    pub(super) fn connect(stream: TcpStream, host: &str, path: &str) -> io::Result<Self> {
        let mut writer = stream.try_clone()?;
        write!(
            writer,
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {HANDSHAKE_KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )?;
        let mut reader = BufReader::new(stream);
        let mut status = String::new();
        reader.read_line(&mut status)?;
        if !status.contains(" 101 ") {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                format!("websocket upgrade refused: {}", status.trim()),
            ));
        }
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if line == "\r\n" {
                break;
            }
        }
        Ok(Self { reader, writer })
    }

    pub(super) fn send_text(&mut self, text: &str) -> io::Result<()> {
        self.send_frame(OP_TEXT, text.as_bytes())
    }

    pub(super) fn read_text(&mut self) -> io::Result<String> {
        let mut message = Vec::new();
        loop {
            let (fin, opcode, payload) = self.read_frame()?;
            match opcode {
                OP_PING => self.send_frame(OP_PONG, &payload)?,
                OP_PONG => {}
                OP_CLOSE => return Err(io::ErrorKind::ConnectionAborted.into()),
                OP_TEXT | OP_CONTINUATION => {
                    message.extend_from_slice(&payload);
                    if message.len() > MAX_MESSAGE {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    if fin {
                        return String::from_utf8(message)
                            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
                    }
                }
                _ => {}
            }
        }
    }

    fn read_frame(&mut self) -> io::Result<(bool, u8, Vec<u8>)> {
        let mut head = [0u8; 2];
        self.reader.read_exact(&mut head)?;
        let fin = head[0] & 0x80 != 0;
        let opcode = head[0] & 0x0F;
        let masked = head[1] & 0x80 != 0;
        let len = match head[1] & 0x7F {
            126 => {
                let mut buf = [0u8; 2];
                self.reader.read_exact(&mut buf)?;
                usize::from(u16::from_be_bytes(buf))
            }
            127 => {
                let mut buf = [0u8; 8];
                self.reader.read_exact(&mut buf)?;
                usize::try_from(u64::from_be_bytes(buf))
                    .map_err(|_| io::ErrorKind::InvalidData)?
            }
            n => usize::from(n),
        };
        if len > MAX_MESSAGE {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut mask = [0u8; 4];
        if masked {
            self.reader.read_exact(&mut mask)?;
        }
        let mut payload = vec![0u8; len];
        self.reader.read_exact(&mut payload)?;
        if masked {
            apply_mask(&mut payload, mask);
        }
        Ok((fin, opcode, payload))
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let mut mask = [0u8; 4];
        getrandom::getrandom(&mut mask).map_err(|e| io::Error::other(e.to_string()))?;
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | opcode);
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
        let start = frame.len();
        frame.extend_from_slice(payload);
        apply_mask(&mut frame[start..], mask);
        self.writer.write_all(&frame)
    }
}

fn apply_mask(data: &mut [u8], mask: [u8; 4]) {
    for (i, byte) in data.iter_mut().enumerate() {
        *byte ^= mask[i % 4];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn server_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut frame = vec![0x80 | opcode];
        if payload.len() < 126 {
            frame.push(payload.len() as u8);
        } else {
            frame.push(126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(payload);
        frame
    }

    #[test]
    fn handshake_send_and_receive_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
            }
            conn.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n")
                .unwrap();
            let mut head = [0u8; 2];
            reader.read_exact(&mut head).unwrap();
            assert_eq!(head[1] & 0x80, 0x80);
            let len = usize::from(head[1] & 0x7F);
            let mut mask = [0u8; 4];
            reader.read_exact(&mut mask).unwrap();
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body).unwrap();
            apply_mask(&mut body, mask);
            assert_eq!(body, b"ping-me");
            conn.write_all(&server_frame(OP_PING, b"x")).unwrap();
            let long = "a".repeat(300);
            let (first, second) = long.as_bytes().split_at(100);
            let mut part = server_frame(OP_TEXT, first);
            part[0] &= 0x7F;
            conn.write_all(&part).unwrap();
            conn.write_all(&server_frame(OP_CONTINUATION, second)).unwrap();
            let mut pong = [0u8; 2];
            reader.read_exact(&mut pong).unwrap();
            assert_eq!(pong[0] & 0x0F, OP_PONG);
            let mut pong_mask = [0u8; 4];
            reader.read_exact(&mut pong_mask).unwrap();
            let mut pong_body = vec![0u8; usize::from(pong[1] & 0x7F)];
            reader.read_exact(&mut pong_body).unwrap();
            apply_mask(&mut pong_body, pong_mask);
            assert_eq!(pong_body, b"x");
            long
        });
        let stream = TcpStream::connect(addr).unwrap();
        let mut ws = WebSocket::connect(stream, "127.0.0.1", "/devtools/browser/x").unwrap();
        ws.send_text("ping-me").unwrap();
        let text = ws.read_text().unwrap();
        assert_eq!(text, server.join().unwrap());
    }
}
