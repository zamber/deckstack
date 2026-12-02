//! DS-185 repro/regression test: short-lived subscribed connections must not leak
//! file descriptors.
//!
//! The live daemon wedged after 2 days: 1022/1024 fds open (all sockets) and
//! `ds-ipc: accept error: Too many open files (os error 24)` in a loop. Root cause:
//! a control connection that ran `subscribe` left a bus `IpcSink` (and for
//! `/telemetry/*` a store watcher) holding a `Connection` clone — the cloned
//! writer + timeout streams are 2 fds per connection, and nothing ever removed the
//! subscribers of a dead connection, so the fds stayed open for the process lifetime.
//!
//! This test runs in its own process (integration-test binary) so `/proc/self/fd`
//! counts are not polluted by other tests: it boots an in-process ds-ipc `Server`
//! with the real `DaemonHandler` plus a `PreviewServer`, opens 500 control
//! connections (hello/auth/`subscribe`, every 15th also a `/telemetry/*` store
//! subscription, then close) and 50 preview HTTP + 30 preview WS connections, and
//! asserts the fd count and the live-connection counters return to baseline.
//! Before the DS-185 fix this failed with delta ≈ 1000 (2 fds per dead subscribed
//! control connection).

use ds_daemon::ipc::{DaemonHandler, StatusInfo};
use ds_daemon::lifecycle::{self, Shutdown};
use ds_daemon::preview::{self, PreviewServer};
use ds_daemon::router::Bus;
use ds_daemon::state::StateTask;
use ds_state::Store;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

fn fd_count() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .map(|d| d.count())
        .unwrap_or(0)
}

fn ipc_roundtrip(stream: UnixStream, token: &str, telemetry_path: Option<String>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut w = stream;
    let mut send = |v: Value| {
        let mut line = serde_json::to_vec(&v).unwrap();
        line.push(b'\n');
        w.write_all(&line).unwrap();
        w.flush().unwrap();
    };
    let recv = |reader: &mut BufReader<UnixStream>| -> Value {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(line.trim()).unwrap()
    };
    send(json!({"id": 0, "op": "hello", "protocol": 1, "client": "ds185"}));
    assert_eq!(recv(&mut reader)["ok"], json!(true));
    send(json!({"id": 1, "op": "auth", "token": token, "scope": "admin"}));
    assert_eq!(recv(&mut reader)["ok"], json!(true));
    // a bus subscription — the leak vector: the IpcSink holds a Connection clone
    send(json!({"id": 2, "op": "subscribe", "path": "/controls"}));
    assert_eq!(recv(&mut reader)["ok"], json!(true));
    // a direct store (/telemetry) subscription on a per-connection pattern
    if let Some(p) = telemetry_path {
        send(json!({"id": 3, "op": "subscribe", "path": p}));
        assert_eq!(recv(&mut reader)["ok"], json!(true));
    }
    // client closes; the server must reap the connection and its subscribers
}

/// One minimal WS client frame exchange (RFC 6455): handshake + one masked text
/// frame in, one text frame out.
struct Ws {
    s: TcpStream,
    pending: Vec<u8>,
}

impl Ws {
    fn connect(port: u16, token: &str) -> Ws {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let req = format!(
            "GET /preview/ws?token={token} HTTP/1.1\r\nHost: 127.0.0.1\r\n\
             Upgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut buf = Vec::new();
        let mut b = [0u8; 1024];
        loop {
            let n = s.read(&mut b).unwrap();
            buf.extend_from_slice(&b[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                assert!(head.starts_with("HTTP/1.1 101"), "{head}");
                return Ws {
                    s,
                    pending: buf[pos + 4..].to_vec(),
                };
            }
        }
    }

    fn read_exact(&mut self, n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            if self.pending.is_empty() {
                let mut b = [0u8; 4096];
                let k = self.s.read(&mut b).unwrap();
                assert!(k > 0, "ws closed");
                self.pending.extend_from_slice(&b[..k]);
            }
            let take = (n - out.len()).min(self.pending.len());
            out.extend_from_slice(&self.pending[..take]);
            self.pending.drain(..take);
        }
        out
    }

    fn send_text(&mut self, v: &Value) {
        let payload = serde_json::to_vec(v).unwrap();
        let mask = [0x11, 0x22, 0x33, 0x44];
        let mut frame = vec![0x81u8];
        if payload.len() < 126 {
            frame.push(0x80 | payload.len() as u8);
        } else {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.s.write_all(&frame).unwrap();
    }

    fn recv(&mut self) -> Value {
        let head = self.read_exact(2);
        assert_eq!(head[0] & 0x0F, 0x1, "expected a text frame");
        let mut len = (head[1] & 0x7F) as usize;
        if len == 126 {
            let b = self.read_exact(2);
            len = u16::from_be_bytes([b[0], b[1]]) as usize;
        }
        let payload = self.read_exact(len);
        serde_json::from_slice(&payload).unwrap()
    }
}

#[test]
fn fds_and_live_counters_return_to_baseline_after_many_subscribed_connections() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    lifecycle::prepare_data_dir(&dir).unwrap();
    let token = lifecycle::ensure_token(&dir).unwrap();
    let bus = Bus::new();
    let (state, st) = StateTask::spawn(Store::fresh(), None, bus.clone());
    let status = StatusInfo {
        pid: std::process::id(),
        device: "none".into(),
        started_ms: lifecycle::now_ms(),
        device_status: Arc::new(std::sync::Mutex::new(Some("none".into()))),
    };
    let handler = Arc::new(DaemonHandler::new(
        state.clone(),
        bus.clone(),
        Shutdown::manual(),
        status,
        ds_daemon::server_name(),
    ));
    let config = ds_ipc::ServerConfig {
        server_name: ds_daemon::server_name(),
        idle_timeout: Some(Duration::from_secs(5)),
        ..ds_ipc::ServerConfig::default()
    };
    let server = ds_ipc::Server::bind(&dir.join("daemon.sock"), &dir, config).unwrap();
    let _accept = server.start(handler).unwrap();

    // the /preview surface too (HTTP + WS connections), as in the live daemon
    let preview_srv = PreviewServer::start(
        state.clone(),
        bus.clone(),
        None,
        &dir,
        Shutdown::manual(),
        true,
    )
    .unwrap();
    let pport = preview_srv.port();

    // let the accept threads come up, then measure the baseline
    std::thread::sleep(Duration::from_millis(300));
    // DS-185 guard endpoint: fd budget + live connection counts
    let mut s = TcpStream::connect(("127.0.0.1", pport)).unwrap();
    s.write_all(
        format!(
            "GET /preview/api/process HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    )
    .unwrap();
    let mut resp = Vec::new();
    let _ = s.read_to_end(&mut resp);
    let body = String::from_utf8_lossy(&resp);
    let json_part = body.split("\r\n\r\n").nth(1).unwrap_or("");
    let pv: Value = serde_json::from_str(json_part).unwrap();
    assert!(pv["open_fds"].as_u64().unwrap() > 0, "{pv}");
    assert!(
        pv["fd_soft_limit"].as_u64().unwrap() >= pv["open_fds"].as_u64().unwrap(),
        "{pv}"
    );
    assert!(
        pv.get("fd_warn").is_some() && pv.get("control_connections").is_some(),
        "{pv}"
    );
    assert!(pv.get("preview_connections").is_some(), "{pv}");

    let baseline = fd_count();
    let base_control = ds_ipc::server::live_control_connections();
    let base_preview = preview::preview_live_connections();

    let n_control = 500;
    let n_preview_http = 50;
    let n_preview_ws = 30;
    for i in 0..n_control {
        let stream = UnixStream::connect(dir.join("daemon.sock")).unwrap();
        let tel = if i % 15 == 0 {
            Some(format!("/telemetry/ds185/{i}"))
        } else {
            None
        };
        ipc_roundtrip(stream, &token, tel);
    }
    for _ in 0..n_preview_http {
        let mut s = TcpStream::connect(("127.0.0.1", pport)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let req = format!(
            "GET /preview/api/state HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf); // server closes after the response
    }
    let mut ws_clients = Vec::new();
    for i in 0..n_preview_ws {
        let mut ws = Ws::connect(pport, &token);
        assert_eq!(ws.recv()["op"], json!("preview.hello"));
        assert_eq!(ws.recv()["op"], json!("preview.snapshot"));
        ws.send_text(&json!({"id": i as i64 + 1, "op": "subscribe", "path": "/controls"}));
        let ack = ws.recv();
        assert_eq!(ack["subscribed"], json!("/controls"));
        ws_clients.push(ws);
    }
    // while all WS clients are open they are counted live
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        preview::preview_live_connections() >= base_preview + n_preview_ws,
        "preview live counter did not count the open ws connections"
    );
    drop(ws_clients);

    // give the accept/connection threads a moment to notice EOF and reap
    std::thread::sleep(Duration::from_millis(1500));
    let after = fd_count();
    let delta = after.saturating_sub(baseline);
    eprintln!(
        "DS-185 repro: fds baseline {baseline} -> {after} (delta {delta}); \
         control conns {base_control} -> {}, preview conns {base_preview} -> {}",
        ds_ipc::server::live_control_connections(),
        preview::preview_live_connections()
    );
    assert!(
        delta <= 12,
        "DS-185: fd leak — baseline {baseline}, after {n_control} control + {n_preview_http} preview http \
         + {n_preview_ws} preview ws connections: {after} (delta {delta})"
    );
    assert_eq!(
        ds_ipc::server::live_control_connections(),
        base_control,
        "DS-185: control live-connection counter did not return to baseline"
    );
    assert_eq!(
        preview::preview_live_connections(),
        base_preview,
        "DS-185: preview live-connection counter did not return to baseline"
    );

    preview_srv.cleanup();
    state.stop();
    st.join().unwrap();
}
