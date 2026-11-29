//! Integration test for DS-153: boot a **private** ds-vdev virtual device + the real
//! `ds-daemon` binary on a temp dir, connect a `ds_render::Renderer` over the daemon
//! API, set content state, tick once, and assert:
//!
//! 1. frames arrive at the vdev for the `keys` and `dial` stream targets
//!    (`ds_vdev::ctl` `frames <target>` shows `target <sha256> <n>B seq=<k>`), and the
//!    seq advances when the content changes and the renderer ticks again;
//! 2. the `/preview/ws` `frame` op returns the frame (base64 payload with an image
//!    magic) — a minimal hand-rolled WebSocket client, no extra deps.
//!
//! Skips (passes trivially) when the `ds-daemon` binary is not built next to the
//! workspace target dir, so `cargo test --workspace` stays green everywhere.

use ds_client::Client;
use ds_render::render::{RenderConfig, Renderer};
use ds_vdev::{HubConfig, VdevServer};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn daemon_bin() -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug/ds-daemon")
        .canonicalize()
        .ok()?;
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

struct DaemonChild {
    child: Child,
    data_dir: PathBuf,
    stderr_log: PathBuf,
}

impl DaemonChild {
    fn start(data_dir: &Path, device: &str) -> Self {
        std::fs::create_dir_all(data_dir).unwrap();
        let stderr_log = data_dir.join("daemon.stderr.log");
        let stderr = std::fs::File::create(&stderr_log).unwrap();
        let child = Command::new(daemon_bin().expect("checked by caller"))
            .args([
                "run",
                "--device",
                device,
                "--data-dir",
                &data_dir.display().to_string(),
                "--preview",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr))
            .spawn()
            .expect("spawn ds-daemon");
        Self {
            child,
            data_dir: data_dir.to_path_buf(),
            stderr_log,
        }
    }

    fn wait_ready(&mut self, timeout: Duration) {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if UnixStream::connect(self.data_dir.join("daemon.sock")).is_ok() {
                // and the preview port file
                if self.data_dir.join("http.port").exists() {
                    return;
                }
            }
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!(
                    "ds-daemon exited early with {status}; stderr:\n{}",
                    std::fs::read_to_string(&self.stderr_log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "ds-daemon not ready within {timeout:?}; stderr:\n{}",
            std::fs::read_to_string(&self.stderr_log).unwrap_or_default()
        );
    }

    fn stop(&mut self) {
        if self.child.try_wait().unwrap().is_some() {
            return; // already exited
        }
        let pid = self.child.id();
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if self.child.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
    }
}

impl Drop for DaemonChild {
    fn drop(&mut self) {
        self.stop();
    }
}

fn connect_client(dir: &Path) -> Client {
    let mut c = Client::connect(&dir.join("daemon.sock")).expect("connect daemon.sock");
    c.hello("ds-render-itest").expect("hello");
    c.authenticate_token_file(Some(&dir.join("token")))
        .expect("auth");
    c
}

fn set_value(c: &mut Client, path: &str, value: Value) {
    let r = c
        .set(json!([{"op": "set", "path": path, "value": value}]), None)
        .expect("set");
    assert_eq!(r["ok"], json!(true), "set {path}: {r}");
}

/// Poll `frames <target>` on the vdev control socket until a frame line appears.
fn wait_for_frame(vdev_sock: &Path, target: &str, timeout: Duration) -> Option<String> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Ok(lines) = ds_vdev::ctl::request(vdev_sock, &format!("frames {target}")) {
            if let Some(line) = lines.first() {
                return Some(line.clone());
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

fn frame_seq(line: &str) -> Option<u64> {
    line.split("seq=").nth(1)?.trim().parse::<u64>().ok()
}

// ---- tiny base64 (RFC 4648, no padding needed for our use) ----

fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18 & 63) as usize] as char);
        out.push(T[(n >> 12 & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6 & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn b64_decode(s: &str) -> Vec<u8> {
    let mut vals = Vec::with_capacity(s.len());
    for c in s.chars() {
        if c == '=' {
            break;
        }
        let v = match c {
            'A'..='Z' => c as u8 - b'A',
            'a'..='z' => c as u8 - b'a' + 26,
            '0'..='9' => c as u8 - b'0' + 52,
            '+' => 62,
            '/' => 63,
            _ => panic!("bad b64 char {c:?}"),
        };
        vals.push(v);
    }
    let mut out = Vec::new();
    for chunk in vals.chunks(4) {
        let mut n: u32 = 0;
        for (i, v) in chunk.iter().enumerate() {
            n |= (*v as u32) << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    out
}

// ---- minimal RFC 6455 client (text frames only) ----

struct Ws {
    stream: TcpStream,
    reader: BufReader<TcpStream>,
}

impl Ws {
    fn connect(port: u16, token: &str) -> Self {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("tcp to preview");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let key = b64_encode(b"ds-render-itest-0");
        let req = format!(
            "GET /preview/ws?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut head = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        assert!(head.starts_with("HTTP/1.1 101"), "upgrade failed: {head}");
        Self { stream, reader }
    }

    /// Send one masked text frame (clients must mask).
    fn send_text(&mut self, text: &str) {
        let payload = text.as_bytes();
        let mut frame = vec![0x81u8];
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        match payload.len() {
            0..=125 => frame.push(0x80 | payload.len() as u8),
            126..=65535 => {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            }
            _ => {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            }
        }
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        self.stream.write_all(&frame).unwrap();
    }

    /// Read one server frame; returns (opcode, payload).
    fn recv(&mut self) -> (u8, Vec<u8>) {
        let mut hdr = [0u8; 2];
        self.reader.read_exact(&mut hdr).unwrap();
        let opcode = hdr[0] & 0x0f;
        let masked = hdr[1] & 0x80 != 0;
        let mut len = (hdr[1] & 0x7f) as u64;
        if len == 126 {
            let mut b = [0u8; 2];
            self.reader.read_exact(&mut b).unwrap();
            len = u16::from_be_bytes(b) as u64;
        } else if len == 127 {
            let mut b = [0u8; 8];
            self.reader.read_exact(&mut b).unwrap();
            len = u64::from_be_bytes(b);
        }
        let mut mask = [0u8; 4];
        if masked {
            self.reader.read_exact(&mut mask).unwrap();
        }
        let mut payload = vec![0u8; len as usize];
        self.reader.read_exact(&mut payload).unwrap();
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        (opcode, payload)
    }

    /// Read until a text frame whose JSON has `op == want`; returns the parsed value.
    fn recv_op(&mut self, want: &str) -> Value {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            let (opcode, payload) = self.recv();
            if opcode == 0x8 {
                panic!("server closed the ws");
            }
            if opcode != 0x1 && opcode != 0x0 {
                continue;
            }
            let msg: Value = serde_json::from_slice(&payload).expect("json text frame");
            if msg.get("op").and_then(Value::as_str) == Some(want) {
                return msg;
            }
        }
        panic!("timed out waiting for ws op {want:?}");
    }
}

#[test]
fn content_state_flows_to_vdev_frames_and_preview_ws() {
    let Some(_bin) = daemon_bin() else {
        eprintln!("skip: target/debug/ds-daemon not built");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let vdev_sock = tmp.path().join("vdev.sock");
    let _vdev = VdevServer::start(&vdev_sock, HubConfig::default()).unwrap();
    let data_dir = tmp.path().join("data");
    let mut daemon = DaemonChild::start(&data_dir, &format!("virtual:{}", vdev_sock.display()));
    daemon.wait_ready(Duration::from_secs(15));
    let token = std::fs::read_to_string(data_dir.join("token"))
        .unwrap()
        .trim()
        .to_string();
    let port: u16 = std::fs::read_to_string(data_dir.join("http.port"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    // no panel/dial frames before the renderer pushes (vdev ctl spells the panel
    // target "panel"; the wire target stays "keys")
    assert!(ds_vdev::ctl::request(&vdev_sock, "frames panel").is_err());
    assert!(ds_vdev::ctl::request(&vdev_sock, "frames dial").is_err());

    // content state via the daemon API (what a UI consumer would send)
    let mut c = connect_client(&data_dir);
    set_value(
        &mut c,
        "/controls/keys/3/image",
        json!({"kind": "color", "value": "#ff8800"}),
    );
    set_value(&mut c, "/controls/keys/3/label", json!("DS153"));
    set_value(
        &mut c,
        "/controls/dial/image",
        json!({"kind": "color", "value": "#00aa44"}),
    );
    set_value(&mut c, "/controls/dial/label", json!("Menu"));

    // the renderer: connect + one tick (CPU canvas — no GPU needed for the assertion)
    let cfg = RenderConfig {
        socket: Some(data_dir.join("daemon.sock")),
        stream_sock: Some(data_dir.join("stream.sock")),
        token: Some(data_dir.join("token")),
        targets: vec!["keys".to_string(), "dial".to_string()],
        fps: 0,
        layers: vec![],
        poll_ms: 50,
        config_file: None,
    };
    let mut renderer = Renderer::connect(&cfg).expect("renderer connect");
    assert!(renderer.tick(true).expect("tick"), "first tick pushes");

    // frames arrived at the vdev for both targets
    let panel_line = wait_for_frame(&vdev_sock, "panel", Duration::from_secs(10))
        .expect("panel (wire: keys) frame on the vdev");
    let dial_line = wait_for_frame(&vdev_sock, "dial", Duration::from_secs(10))
        .expect("dial frame on the vdev");
    assert!(panel_line.starts_with("panel "), "{panel_line}");
    assert!(dial_line.starts_with("dial "), "{dial_line}");
    let seq1 = frame_seq(&panel_line).expect("seq in {panel_line}");

    // /preview/ws frame op returns the frame as base64 with an image magic
    let mut ws = Ws::connect(port, &token);
    let _hello = ws.recv_op("preview.hello");
    let _snap = ws.recv_op("preview.snapshot");
    ws.send_text(r#"{"id": 1, "op": "frame", "target": "keys"}"#);
    let mut frame_msg = None;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        let (opcode, payload) = ws.recv();
        if opcode != 0x1 && opcode != 0x0 {
            continue;
        }
        let msg: Value = serde_json::from_slice(&payload).unwrap();
        if msg.get("op").and_then(Value::as_str) == Some("preview.frame")
            && msg.get("target").and_then(Value::as_str) == Some("keys")
        {
            frame_msg = Some(msg);
            break;
        }
    }
    let frame_msg = frame_msg.expect("preview.frame for keys");
    let data = frame_msg["data"].as_str().expect("base64 data");
    assert!(!data.is_empty(), "frame data present: {frame_msg}");
    let bytes = b64_decode(data);
    assert!(
        bytes.starts_with(b"\x89PNG") || bytes.starts_with(b"\xff\xd8"),
        "frame payload is PNG or JPEG, got {:02x?}",
        &bytes[..4]
    );

    // change the content, tick again: the vdev seq advances
    set_value(
        &mut c,
        "/controls/keys/3/image",
        json!({"kind": "color", "value": "#0088ff"}),
    );
    assert!(renderer.tick(false).expect("tick on change"));
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seq2 = None;
    while Instant::now() < deadline {
        if let Ok(lines) = ds_vdev::ctl::request(&vdev_sock, "frames panel") {
            if let Some(line) = lines.first() {
                if let Some(s) = frame_seq(line) {
                    if s > seq1 {
                        seq2 = Some(s);
                        break;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        seq2.is_some(),
        "panel frame seq advanced after content change"
    );

    // a no-change tick pushes nothing
    assert!(!renderer.tick(false).unwrap(), "no change -> no push");

    drop(c);
    drop(renderer);
    daemon.stop();
}

/// DS-161 robustness: bad content never panics the renderer (the target keeps its last
/// good frame on the device), and after a full daemon restart the renderer reconnects
/// (control re-auth + stream credit re-handshake) and pushes again.
#[test]
fn bad_content_is_survived_and_daemon_restart_reconnects() {
    let Some(_bin) = daemon_bin() else {
        eprintln!("skip: target/debug/ds-daemon not built");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let vdev_sock = tmp.path().join("vdev.sock");
    let _vdev = VdevServer::start(&vdev_sock, HubConfig::default()).unwrap();
    let data_dir = tmp.path().join("data");
    let mut daemon = DaemonChild::start(&data_dir, &format!("virtual:{}", vdev_sock.display()));
    daemon.wait_ready(Duration::from_secs(15));

    let cfg = RenderConfig {
        socket: Some(data_dir.join("daemon.sock")),
        stream_sock: Some(data_dir.join("stream.sock")),
        token: Some(data_dir.join("token")),
        targets: vec!["keys".to_string(), "dial".to_string()],
        fps: 0,
        layers: vec![ds_render::LayerConfig {
            name: "vignette".into(),
            strength: 0.5,
            density: 0.4,
            ..Default::default()
        }],
        poll_ms: 50,
        config_file: None,
    };
    let mut renderer = Renderer::connect(&cfg).expect("renderer connect");
    let mut c = connect_client(&data_dir);
    set_value(
        &mut c,
        "/controls/keys/3/image",
        json!({"kind": "color", "value": "#ff8800"}),
    );
    assert!(renderer.tick(true).expect("tick"), "first tick pushes");
    let panel_line =
        wait_for_frame(&vdev_sock, "panel", Duration::from_secs(10)).expect("panel frame");
    let seq1 = frame_seq(&panel_line).expect("seq");

    // bad content: an unreadable file visual + a broken icon name — must not panic,
    // the frame still goes out (file falls back to a dark tile)
    set_value(
        &mut c,
        "/controls/keys/3/image",
        json!({"kind": "file", "path": "/nonexistent/nope.png"}),
    );
    set_value(&mut c, "/controls/keys/4/label", json!("x".repeat(32)));
    assert!(
        renderer.tick(false).expect("tick survives bad content"),
        "bad content still pushes (fallback tile)"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seq2 = None;
    while Instant::now() < deadline {
        if let Ok(lines) = ds_vdev::ctl::request(&vdev_sock, "frames panel") {
            if let Some(s) = lines.first().and_then(|l| frame_seq(l)) {
                if s > seq1 {
                    seq2 = Some(s);
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(seq2.is_some(), "frame advanced after bad content");

    // daemon restart on the same data dir: the renderer reconnects (control + stream
    // re-handshake) and the next tick lands on the vdev again
    daemon.stop();
    let mut daemon2 = DaemonChild::start(&data_dir, &format!("virtual:{}", vdev_sock.display()));
    daemon2.wait_ready(Duration::from_secs(15));
    let mut c2 = connect_client(&data_dir); // the old client c died with the daemon
    set_value(
        &mut c2,
        "/controls/keys/3/image",
        json!({"kind": "color", "value": "#00ff88"}),
    );
    renderer
        .reconnect()
        .expect("reconnect after daemon restart");
    assert!(
        renderer.tick(true).expect("tick after reconnect"),
        "push after reconnect"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seq3 = None;
    while Instant::now() < deadline {
        if let Ok(lines) = ds_vdev::ctl::request(&vdev_sock, "frames panel") {
            if let Some(s) = lines.first().and_then(|l| frame_seq(l)) {
                if s > seq2.unwrap_or(0) {
                    seq3 = Some(s);
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(seq3.is_some(), "frame advanced after reconnect+restart");

    drop(c);
    drop(c2);
    drop(renderer);
    daemon2.stop();
}

#[test]
fn base64_roundtrip() {
    for s in [
        "",
        "a",
        "ab",
        "abc",
        "abcd",
        "hello world, this is ds-render!",
    ] {
        assert_eq!(b64_decode(&b64_encode(s.as_bytes())), s.as_bytes());
    }
}
