//! The DSF1 frame-push client on the daemon's **stream socket** (`stream.sock`,
//! `docs/contracts/streaming.md`): one persistent connection per target, a `DSctl\n`
//! `stream-open` handshake with a credit budget, then one `DSF1` binary frame per push
//! answered by `stream-ack` (backpressure: when credits run out the daemon re-grants
//! with `stream-credit` as its queue drains — the pusher just blocks on it).
//!
//! This is the ONLY way a peer process puts pixels on the deck: over the socket, never
//! HID (only `ds-daemon` opens the MasterHub).

use ds_ipc::frames::limits::MAX_PAYLOAD_BYTES;
use ds_ipc::frames::{write_frame, Frame, FrameFormat, FrameMeta, DSCTL_MAGIC};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const IO_TIMEOUT: Duration = Duration::from_secs(15);

/// One open stream session on `stream.sock` for a single target.
pub struct StreamPusher {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    target: String,
    seq: u64,
    credits: u32,
}

impl StreamPusher {
    /// Connect to `stream_sock` and `stream-open` `target` with a credit budget.
    pub fn connect(stream_sock: &Path, target: &str) -> Result<Self, String> {
        let writer = UnixStream::connect(stream_sock)
            .map_err(|e| format!("connect {}: {e}", stream_sock.display()))?;
        writer
            .set_read_timeout(Some(IO_TIMEOUT))
            .map_err(|e| e.to_string())?;
        writer
            .set_write_timeout(Some(IO_TIMEOUT))
            .map_err(|e| e.to_string())?;
        let reader = BufReader::new(writer.try_clone().map_err(|e| e.to_string())?);
        let mut p = Self {
            writer,
            reader,
            target: target.to_string(),
            seq: 0,
            credits: 0,
        };
        p.open()?;
        Ok(p)
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Reconnect the stream socket after a daemon restart / socket error: a fresh
    /// connection, a fresh `stream-open` + credit re-handshake (the daemon's session and
    /// credit budget live server-side per connection, so credits restart at 0 and the
    /// first `stream-credit` grant re-arms the pusher). The producer `seq` keeps
    /// counting up across reconnects.
    pub fn reconnect(&mut self, stream_sock: &Path) -> Result<(), String> {
        let writer = UnixStream::connect(stream_sock)
            .map_err(|e| format!("reconnect {}: {e}", stream_sock.display()))?;
        writer
            .set_read_timeout(Some(IO_TIMEOUT))
            .map_err(|e| e.to_string())?;
        writer
            .set_write_timeout(Some(IO_TIMEOUT))
            .map_err(|e| e.to_string())?;
        self.reader = BufReader::new(writer.try_clone().map_err(|e| e.to_string())?);
        self.writer = writer;
        self.credits = 0;
        self.open() // stream-open + wait for the first stream-credit grant
    }

    fn send_ctl(&mut self, v: &Value) -> Result<(), String> {
        self.writer
            .write_all(DSCTL_MAGIC)
            .map_err(|e| format!("write DSctl: {e}"))?;
        self.writer
            .write_all(v.to_string().as_bytes())
            .map_err(|e| format!("write ctl line: {e}"))?;
        self.writer
            .write_all(b"\n")
            .map_err(|e| format!("write ctl nl: {e}"))?;
        self.writer.flush().map_err(|e| format!("flush: {e}"))?;
        Ok(())
    }

    /// Read one `DSctl\n` control line from the daemon.
    fn recv_ctl(&mut self) -> Result<Value, String> {
        let mut magic = [0u8; 6];
        self.reader
            .read_exact(&mut magic)
            .map_err(|e| format!("read DSctl magic: {e}"))?;
        if &magic != DSCTL_MAGIC {
            return Err(format!("expected DSctl magic, got {magic:?}"));
        }
        let mut line = String::new();
        self.reader
            .read_line(&mut line)
            .map_err(|e| format!("read ctl line: {e}"))?;
        serde_json::from_str(line.trim()).map_err(|e| format!("bad ctl json: {e}"))
    }

    /// The `stream-open` handshake; blocks until the first `stream-credit` grant.
    fn open(&mut self) -> Result<(), String> {
        self.send_ctl(&json!({
            "op": "stream-open", "target": self.target, "credits": 64
        }))?;
        loop {
            let msg = self.recv_ctl()?;
            match msg.get("op").and_then(Value::as_str) {
                Some("stream-credit") => {
                    self.credits = msg.get("credits").and_then(Value::as_u64).unwrap_or(0) as u32;
                    return Ok(());
                }
                Some("stream-nack") => {
                    return Err(format!("stream-open nacked: {msg}"));
                }
                _ if msg.get("ok") == Some(&Value::Bool(false)) => {
                    return Err(format!("stream-open refused: {msg}"));
                }
                _ => {} // unrelated control line: keep waiting
            }
        }
    }

    /// Push one frame (already-encoded payload, e.g. PNG) and wait for its `stream-ack`.
    /// Returns the sequence number used. Blocks while the credit budget is exhausted.
    pub fn push(
        &mut self,
        payload: &[u8],
        format: FrameFormat,
        w: u32,
        h: u32,
    ) -> Result<u64, String> {
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err(format!(
                "payload {} B exceeds the {} B wire cap",
                payload.len(),
                MAX_PAYLOAD_BYTES
            ));
        }
        while self.credits == 0 {
            let msg = self.recv_ctl()?;
            match msg.get("op").and_then(Value::as_str) {
                Some("stream-credit") => {
                    self.credits = msg.get("credits").and_then(Value::as_u64).unwrap_or(0) as u32;
                }
                Some("stream-nack") => return Err(format!("nacked while waiting: {msg}")),
                _ if msg.get("ok") == Some(&Value::Bool(false)) => {
                    return Err(format!("refused while waiting: {msg}"));
                }
                _ => {}
            }
        }
        self.seq += 1;
        let seq = self.seq;
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_millis() as u64;
        let meta = FrameMeta {
            target: self.target.clone(),
            seq,
            ts_ms,
            format,
            w: Some(w),
            h: Some(h),
            frames: Some(1),
            fps: None,
            loop_: None,
            crc32: 0,
            max_payload_bytes: MAX_PAYLOAD_BYTES as u32,
        };
        let frame = Frame::new(meta, payload);
        write_frame(&mut self.writer, &frame).map_err(|e| format!("write frame: {}", e.message))?;
        self.writer.flush().map_err(|e| format!("flush: {e}"))?;
        loop {
            let msg = self.recv_ctl()?;
            match msg.get("op").and_then(Value::as_str) {
                Some("stream-ack") => {
                    self.credits = self.credits.saturating_sub(1);
                    return Ok(seq);
                }
                Some("stream-credit") => {
                    self.credits = self.credits.saturating_add(
                        msg.get("credits").and_then(Value::as_u64).unwrap_or(0) as u32,
                    );
                }
                Some("stream-nack") => return Err(format!("frame nacked: {msg}")),
                _ if msg.get("ok") == Some(&Value::Bool(false)) => {
                    return Err(format!("frame refused: {msg}"));
                }
                _ => {}
            }
        }
    }
}

/// One-shot push: open a session, push a single frame, wait for the ack, close.
/// Handy for tests and one-off tools.
pub fn push_frame_once(
    stream_sock: &Path,
    target: &str,
    payload: &[u8],
    format: FrameFormat,
    w: u32,
    h: u32,
    seq: u64,
) -> Result<(), String> {
    let mut p = StreamPusher::connect(stream_sock, target)?;
    p.seq = seq.saturating_sub(1);
    p.push(payload, format, w, h).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_cap_is_the_contract_cap() {
        assert_eq!(MAX_PAYLOAD_BYTES, 16 * 1024 * 1024);
    }

    #[test]
    fn frame_meta_carries_the_wire_constant() {
        let meta = FrameMeta {
            target: "keys".into(),
            seq: 1,
            ts_ms: 0,
            format: FrameFormat::Png,
            w: Some(480),
            h: Some(272),
            frames: Some(1),
            fps: None,
            loop_: None,
            crc32: 0,
            max_payload_bytes: MAX_PAYLOAD_BYTES as u32,
        };
        let v = meta.to_value().unwrap();
        assert_eq!(v["target"], json!("keys"));
        assert_eq!(v["max_payload_bytes"], json!(MAX_PAYLOAD_BYTES as u32));
        let frame = Frame::new(meta, b"payload");
        assert_ne!(frame.meta.crc32, 0);
        let encoded = frame.encode().unwrap();
        assert!(encoded.starts_with(b"DSF1"));
    }
}
