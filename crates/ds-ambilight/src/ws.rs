//! A minimal async WebSocket client for the daemon's read-only `/preview/ws` surface
//! (`docs/contracts/preview.md`): RFC 6455 handshake with the `?token=` query form
//! (browsers cannot set headers; same here), masked client text frames, unmasked
//! server frames, JSON payloads. Hand-rolled base64 — no new dependency, same style
//! as `crates/ds-daemon/src/preview.rs` on the server side.

use serde_json::Value;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const MAX_FRAME: usize = 4 * 1024 * 1024;

fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Decode base64 (standard alphabet, padding tolerated).
pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::with_capacity(s.len());
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => continue,
            _ => return None,
        };
        vals.push(v);
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        let mut n: u32 = 0;
        for (i, v) in chunk.iter().enumerate() {
            n |= u32::from(*v) << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// A tiny deterministic mask source (RFC 6455 only requires the mask, not entropy).
struct Masker(u32);
impl Masker {
    fn new() -> Self {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u32)
            .unwrap_or(0x9e3779b9);
        Self(t | 1)
    }
    fn next(&mut self) -> [u8; 4] {
        // xorshift32
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x.to_le_bytes()
    }
}

/// One `/preview/ws` connection.
pub struct PreviewWs {
    stream: TcpStream,
    masker: Masker,
    buf: Vec<u8>,
}

impl PreviewWs {
    /// Connect to `127.0.0.1:port` and upgrade `/preview/ws?token=…`.
    pub async fn connect(port: u16, token: &str) -> std::io::Result<Self> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
        let key = b64_encode(&Masker::new().next());
        let req = format!(
            "GET /preview/ws?token={token} HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).await?;
        // read the response head
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            match stream.read(&mut byte).await? {
                0 => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "eof in handshake",
                    ))
                }
                _ => {
                    head.push(byte[0]);
                    if head.ends_with(b"\r\n\r\n") {
                        break;
                    }
                    if head.len() > 16 * 1024 {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "handshake head too big",
                        ));
                    }
                }
            }
        }
        let head = String::from_utf8_lossy(&head);
        if !head.starts_with("HTTP/1.1 101") {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("upgrade refused: {}", head.lines().next().unwrap_or("")),
            ));
        }
        Ok(Self {
            stream,
            masker: Masker::new(),
            buf: Vec::new(),
        })
    }

    /// Send one JSON text frame (masked, as clients must).
    pub async fn send_json(&mut self, v: &Value) -> std::io::Result<()> {
        let payload = serde_json::to_vec(v).unwrap();
        let mask = self.masker.next();
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x81); // FIN + text
        let n = payload.len();
        if n < 126 {
            frame.push(0x80 | n as u8);
        } else if n <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(n as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(n as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, b)| b ^ mask[i % 4])
                .collect::<Vec<u8>>(),
        );
        self.stream.write_all(&frame).await
    }

    /// Read exactly `n` more bytes into `self.buf`.
    async fn read_exact(&mut self, n: usize) -> std::io::Result<()> {
        while self.buf.len() < n {
            let mut tmp = [0u8; 8192];
            let r = self.stream.read(&mut tmp).await?;
            if r == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "ws closed",
                ));
            }
            self.buf.extend_from_slice(&tmp[..r]);
        }
        Ok(())
    }

    /// Receive one text frame's JSON, skipping pings (answered) and close frames
    /// (error). `timeout` bounds the wait.
    pub async fn recv_json(&mut self, timeout: Duration) -> std::io::Result<Value> {
        tokio::time::timeout(timeout, async {
            loop {
                self.read_exact(2).await?;
                let b1 = self.buf[0];
                let b2 = self.buf[1];
                let opcode = b1 & 0x0f;
                let masked = b2 & 0x80 != 0;
                let mut len = (b2 & 0x7f) as u64;
                self.buf.drain(..2);
                if len == 126 {
                    self.read_exact(2).await?;
                    len = u16::from_be_bytes([self.buf[0], self.buf[1]]) as u64;
                    self.buf.drain(..2);
                } else if len == 127 {
                    self.read_exact(8).await?;
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&self.buf[..8]);
                    len = u64::from_be_bytes(b);
                    self.buf.drain(..8);
                }
                if len > MAX_FRAME as u64 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "frame too big",
                    ));
                }
                let mask = if masked {
                    self.read_exact(4).await?;
                    let m: [u8; 4] = self.buf[..4].try_into().unwrap();
                    self.buf.drain(..4);
                    Some(m)
                } else {
                    None
                };
                self.read_exact(len as usize).await?;
                let mut payload: Vec<u8> = self.buf.drain(..len as usize).collect();
                if let Some(m) = mask {
                    for (i, b) in payload.iter_mut().enumerate() {
                        *b ^= m[i % 4];
                    }
                }
                match opcode {
                    0x1 | 0x0 => {
                        return serde_json::from_slice(&payload).map_err(|e| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                format!("bad json frame: {e}"),
                            )
                        });
                    }
                    0x9 => {
                        // ping -> pong
                        let mut pong = vec![0x8a];
                        let mask = self.masker.next();
                        pong.push(0x80 | payload.len() as u8);
                        pong.extend_from_slice(&mask);
                        pong.extend(
                            payload
                                .iter()
                                .enumerate()
                                .map(|(i, b)| b ^ mask[i % 4])
                                .collect::<Vec<u8>>(),
                        );
                        self.stream.write_all(&pong).await?;
                    }
                    0x8 => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionAborted,
                            "server closed",
                        ));
                    }
                    _ => {}
                }
            }
        })
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "ws recv timeout"))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        for data in [
            &b""[..],
            b"f",
            b"fo",
            b"foo",
            b"hello ambilight \x00\xff\xfe",
            &vec![7u8; 1000][..],
        ] {
            let enc = b64_encode(data);
            assert_eq!(b64_decode(&enc).unwrap(), data, "{enc}");
        }
        assert_eq!(b64_decode("aGVsbG8="), Some(b"hello".to_vec()));
        assert_eq!(b64_decode("!!!"), None);
    }
}
