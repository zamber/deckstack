//! DS-185 guard tests for `ds-ipc/src/server.rs`: the `Handler::on_disconnect` hook
//! (so a handler can reap per-connection resources that hold `Connection` clones —
//! 2 socket fds each — before they leak for the process lifetime), the fd-budget
//! helpers (`process_fd_stats`, `maybe_warn_fd_budget`), and the process-wide live
//! connection registry (`live_control_connections`).

use ds_ipc::auth::Scope;
use ds_ipc::limits::ServerConfig;
use ds_ipc::message::{Request, Response};
use ds_ipc::server::{self, Connection, Handler, Server};
use ds_ipc::testing::{issue_scoped, write_token_dir, MockHandler};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A handler that counts `on_disconnect` calls and records the connection id.
struct RecordingHandler {
    mock: MockHandler,
    disconnects: AtomicUsize,
    last_conn: Mutex<Option<u64>>,
}

impl Handler for RecordingHandler {
    fn rev(&self) -> u64 {
        self.mock.rev()
    }

    fn handle(&self, conn: &Connection, req: &Request) -> Response {
        self.mock.handle(conn, req)
    }

    fn on_disconnect(&self, conn: &Connection) {
        self.disconnects.fetch_add(1, Ordering::SeqCst);
        *self.last_conn.lock().unwrap() = Some(conn.id());
    }
}

fn boot(handler: Arc<RecordingHandler>) -> (tempfile::TempDir, std::thread::JoinHandle<()>) {
    let tmp = tempfile::tempdir().unwrap();
    let token_dir = tmp.path().join("tokens");
    std::fs::create_dir_all(&token_dir).unwrap();
    write_token_dir(&token_dir).unwrap();
    let socket = tmp.path().join("test.sock");
    let config = ServerConfig {
        server_name: "ds185-test".into(),
        idle_timeout: Some(Duration::from_secs(5)),
        ..ServerConfig::default()
    };
    let server = Server::bind(&socket, &token_dir, config).unwrap();
    let accept = server.start(handler).unwrap();
    (tmp, accept)
}

fn roundtrip(socket: &Path, token: &str, op: &str) {
    let stream = UnixStream::connect(socket).unwrap();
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
    if op != "none" {
        send(json!({"id": 2, "op": op}));
        let r = recv(&mut reader);
        assert_eq!(r["ok"], json!(true), "{r}");
    }
}

#[test]
fn fd_stats_report_open_fds_and_soft_limit() {
    let (open, soft) = server::process_fd_stats();
    assert!(open > 0, "a running process has open fds");
    // Linux test environment: the soft limit is parseable and >= open fds
    let soft = soft.expect("soft limit on Linux");
    assert!(soft >= open, "open {open} <= soft {soft}");
    // the budget warning helper must not panic at any level
    server::maybe_warn_fd_budget("test");
}

#[test]
fn on_disconnect_fires_and_live_counter_tracks_connections() {
    let handler = Arc::new(RecordingHandler {
        mock: MockHandler::new(),
        disconnects: AtomicUsize::new(0),
        last_conn: Mutex::new(None),
    });
    let (tmp, _accept) = boot(Arc::clone(&handler));
    let socket = tmp.path().join("test.sock");
    let token_dir = tmp.path().join("tokens");
    let token = issue_scoped(&token_dir, "ds185", Scope::Admin).unwrap();

    let before = server::live_control_connections();
    roundtrip(&socket, &token, "ping");
    // the connection is live while roundtrip's stream is open; it has been dropped
    // at return, so poll until the counter settles back
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while server::live_control_connections() > before && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        server::live_control_connections(),
        before,
        "live counter did not return to baseline after the client closed"
    );
    // on_disconnect ran exactly once for that connection
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while handler.disconnects.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(handler.disconnects.load(Ordering::SeqCst), 1);
    assert!(handler.last_conn.lock().unwrap().is_some());
}
