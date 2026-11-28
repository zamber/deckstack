//! DS-134 regression tests: replug / move sequences driven through the REAL device loop
//! (the `ds-daemon` binary's `device.rs` run loop) against a ds-vdev virtual deck, and the
//! `/devices` registry + `deck/device/<serial>/*` bus events they must produce.
//!
//! SALON-003 symptom under test: a disconnect registered, but a re-attach did not pop the
//! module back to "connected" in /devices (no reconnect was ever triggered). On the
//! virtual deck the equivalent sequences are `replug` (the socket drops, the host must
//! reconnect, re-handshake, re-push and republish `connected`) and `move <kind> <slot>`
//! (the placement changes under the live transport, the rescan must re-link it and publish
//! `moved` with the new slot while staying connected).

use ds_vdev::{HubConfig, VdevServer};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn daemon_bin() -> &'static str {
    env!("CARGO_BIN_EXE_ds-daemon")
}

struct DaemonChild {
    child: Child,
    data_dir: PathBuf,
    stderr_log: PathBuf,
}

impl DaemonChild {
    fn start(data_dir: &Path, device: &str) -> Self {
        fs::create_dir_all(data_dir).unwrap();
        let stderr_log = data_dir.join("daemon.stderr.log");
        let stderr = fs::File::create(&stderr_log).unwrap();
        let child = Command::new(daemon_bin())
            .args([
                "run",
                "--device",
                device,
                "--data-dir",
                &data_dir.display().to_string(),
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

    fn socket(&self) -> PathBuf {
        self.data_dir.join("daemon.sock")
    }

    fn wait_ready(&mut self, timeout: Duration) {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if UnixStream::connect(self.socket()).is_ok() {
                return;
            }
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!(
                    "ds-daemon exited early with {status}; stderr:\n{}",
                    fs::read_to_string(&self.stderr_log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("ds-daemon did not bind within {timeout:?}");
    }

    fn sigterm_and_wait(&mut self, timeout: Duration) -> Option<i32> {
        let pid = self.child.id();
        let status = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .expect("run kill -TERM");
        assert!(status.success());
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code();
            }
            if start.elapsed() > timeout {
                let _ = self.child.kill();
                panic!("ds-daemon did not exit within {timeout:?} after SIGTERM");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn stderr_text(&self) -> String {
        fs::read_to_string(&self.stderr_log).unwrap_or_default()
    }
}

/// One NDJSON control connection that also collects bus events pushed by a subscription.
struct ControlConn {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    events: Vec<Value>,
    next_id: u64,
}

impl ControlConn {
    fn connect(socket: &Path) -> Self {
        let writer = UnixStream::connect(socket).expect("connect to daemon.sock");
        let reader = BufReader::new(writer.try_clone().unwrap());
        Self {
            reader,
            writer,
            events: Vec::new(),
            next_id: 0,
        }
    }

    fn send(&mut self, v: Value) {
        let mut line = serde_json::to_vec(&v).unwrap();
        line.push(b'\n');
        self.writer.write_all(&line).unwrap();
        self.writer.flush().unwrap();
    }

    /// Read one line; bus events (`op == "event"`) are collected, not returned.
    fn recv_skip_events(&mut self) -> Value {
        loop {
            let mut line = String::new();
            let n = self.reader.read_line(&mut line).unwrap();
            assert!(n > 0, "daemon closed the connection");
            let v: Value = serde_json::from_str(line.trim()).expect("one JSON object per line");
            if v["op"] == "event" {
                self.events.push(v);
                continue;
            }
            return v;
        }
    }

    fn round(&mut self, v: Value) -> Value {
        self.send(v);
        self.recv_skip_events()
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn hello_auth(&mut self, token: &str) {
        let id = self.id();
        let r = self.round(json!({"id": id, "op": "hello", "protocol": 1, "client": "ds-134-itest/1"}));
        assert_eq!(r["ok"], json!(true), "welcome: {r}");
        let id = self.id();
        let r = self.round(json!({"id": id, "op": "auth", "token": token, "scope": "admin"}));
        assert_eq!(r["ok"], json!(true), "auth: {r}");
    }

    fn get(&mut self, path: &str) -> (Value, u64) {
        let id = self.id();
        let r = self.round(json!({"id": id, "op": "get", "path": path}));
        assert_eq!(r["ok"], json!(true), "get {path}: {r}");
        (
            r["result"]["value"].clone(),
            r["rev"].as_u64().unwrap_or(0),
        )
    }

    fn set(&mut self, path: &str, value: Value) {
        let id = self.id();
        let r = self.round(json!({
            "id": id, "op": "set",
            "ops": [{"op": "set", "path": path, "value": value}]
        }));
        assert_eq!(r["ok"], json!(true), "set {path}: {r}");
    }

    fn subscribe(&mut self, pattern: &str) {
        let id = self.id();
        let r = self.round(json!({"id": id, "op": "subscribe", "path": pattern}));
        assert_eq!(r["ok"], json!(true), "subscribe {pattern}: {r}");
    }

    /// Drain the events collected so far (plus any that arrive within `drain`). The
    /// socket read gets a timeout so an idle connection cannot block the test.
    fn take_events(&mut self, drain: Duration) -> Vec<Value> {
        let start = Instant::now();
        loop {
            let remaining = drain.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                break;
            }
            let _ = self.reader.get_ref().set_read_timeout(Some(remaining));
            let mut line = String::new();
            match self.reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
                        if v["op"] == "event" {
                            self.events.push(v);
                        }
                    }
                }
                Err(ref e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    break
                }
                Err(_) => break,
            }
        }
        let _ = self.reader.get_ref().set_read_timeout(None);
        std::mem::take(&mut self.events)
    }
}

struct Stack {
    _tmp: tempfile::TempDir,
    vdev_sock: PathBuf,
    _vdev: VdevServer,
    daemon: DaemonChild,
}

impl Stack {
    fn start() -> (Self, ControlConn) {
        let tmp = tempfile::tempdir().unwrap();
        let vdev_sock = tmp.path().join("vdev.sock");
        let vdev = VdevServer::start(&vdev_sock, HubConfig::default()).unwrap();
        let data_dir = tmp.path().join("data");
        let mut daemon = DaemonChild::start(&data_dir, &format!("virtual:{}", vdev_sock.display()));
        daemon.wait_ready(Duration::from_secs(15));
        let token = fs::read_to_string(data_dir.join("token"))
            .unwrap()
            .trim()
            .to_string();
        let mut conn = ControlConn::connect(&daemon.socket());
        conn.hello_auth(&token);
        (
            Stack {
                _tmp: tmp,
                vdev_sock,
                _vdev: vdev,
                daemon,
            },
            conn,
        )
    }
}

/// The virtual serial of a module kind (`virtual-<pid:04x>`).
fn vserial(pid: u16) -> String {
    format!("virtual-{pid:04x}")
}

/// All six virtual module serials with their pids.
fn all_serials() -> Vec<String> {
    // base 0x01f6, keys 0x01fe, faders 0x0200, knobs 0x0202, rollers 0x0204, dial 0x0206
    vec![
        vserial(0x01f6),
        vserial(0x01fe),
        vserial(0x0200),
        vserial(0x0202),
        vserial(0x0204),
        vserial(0x0206),
    ]
}

fn wait_until(deadline: Duration, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < deadline {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    f()
}

/// Poll `/devices` until `pred` holds on the devices map (or fail after `deadline`).
fn wait_devices(
    conn: &mut ControlConn,
    deadline: Duration,
    mut pred: impl FnMut(&Value) -> bool,
) -> Value {
    let start = Instant::now();
    let mut last = Value::Null;
    while start.elapsed() < deadline {
        let (devs, _rev) = conn.get("/devices");
        last = devs.clone();
        if pred(&devs) {
            return devs;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("devices predicate not met within {deadline:?}; /devices = {last}");
}

#[test]
fn vdev_replug_reconnects_republishes_connected_and_repushes_the_frame() {
    let (mut stack, mut conn) = Stack::start();
    conn.subscribe("/deck/device/*");

    // boot: every virtual module registered connected with its reference slot
    let devs = wait_devices(&mut conn, Duration::from_secs(10), |d| {
        d.as_object().map(|m| m.len() == 6).unwrap_or(false)
    });
    for serial in all_serials() {
        let e = &devs[&serial];
        assert_eq!(
            e["connection"], json!("connected"),
            "{serial} must be connected after boot: {e}"
        );
        assert!(e["slot"].is_string(), "{serial} carries its slot: {e}");
    }
    // push a colour so the re-push after the reconnect is observable on the vdev
    conn.set(
        "/controls/keys/0/image",
        json!({"kind": "color", "value": "#3cc86e"}),
    );
    assert!(
        wait_until(Duration::from_secs(10), || {
            ds_vdev::ctl::request(&stack.vdev_sock, "frames key:0").is_ok()
        }),
        "no key:0 frame after the colour set"
    );
    conn.take_events(Duration::from_millis(300));

    // HOT REPLUG: the vdev closes every connection; the host must reconnect, re-handshake,
    // re-push and republish `connected` — within the 5 s replug budget, no daemon restart.
    let replug_at = Instant::now();
    let reply = ds_vdev::ctl::request(&stack.vdev_sock, "replug").unwrap();
    assert!(reply[0].contains("replug requested"), "{reply:?}");

    // Poll until the disconnect registered AND every module is connected again with a
    // post-replug `connected` event on the bus (events are ordered per subscriber, so the
    // first `disconnected` marks the replug boundary).
    let mut all_events: Vec<Value> = Vec::new();
    let mut devs = Value::Null;
    let mut ok = false;
    while replug_at.elapsed() < Duration::from_secs(5) {
        let (st, _rev) = conn.get("/devices");
        devs = st;
        all_events.extend(conn.take_events(Duration::from_millis(150)));
        let mut after_disconnect = false;
        let mut connected_after = 0usize;
        for e in &all_events {
            let topic = e["topic"].as_str().unwrap_or("");
            if topic.ends_with("/disconnected") {
                after_disconnect = true;
            } else if after_disconnect && topic.ends_with("/connected") {
                connected_after += 1;
            }
        }
        let all_connected = devs
            .as_object()
            .map(|m| {
                m.len() == 6 && m.values().all(|e| e["connection"] == json!("connected"))
            })
            .unwrap_or(false);
        if all_connected && connected_after >= 6 {
            ok = true;
            break;
        }
    }
    let reconnect_elapsed = replug_at.elapsed();
    assert!(
        ok,
        "after replug not every module was re-connected with a connected event within 5 s; \
         /devices = {devs}; events = {all_events:?}"
    );
    assert!(
        reconnect_elapsed <= Duration::from_secs(5),
        "replug took {reconnect_elapsed:?}, over the 5 s budget"
    );
    // the re-pushed frame reached the vdev again after the reconnect
    assert!(
        wait_until(Duration::from_secs(5), || {
            ds_vdev::ctl::request(&stack.vdev_sock, "frames key:0").is_ok()
        }),
        "no re-pushed key:0 frame after the replug"
    );

    // the bus events: a `connected` event per module after the disconnect, with
    // slot/position/orientation, and the /devices entry agrees with the payload
    let events = all_events;
    let mut after_disconnect = false;
    let mut connected: Vec<&Value> = Vec::new();
    for e in &events {
        let topic = e["topic"].as_str().unwrap_or("");
        if topic.ends_with("/disconnected") {
            after_disconnect = true;
        } else if after_disconnect && topic.ends_with("/connected") {
            connected.push(e);
        }
    }
    for serial in all_serials() {
        let topic = format!("deck/device/{serial}/connected");
        let ev = connected
            .iter()
            .find(|e| e["topic"] == json!(topic))
            .unwrap_or_else(|| panic!("no connected event for {topic}; events: {events:?}"));
        assert!(ev["payload"]["slot"].is_string(), "{topic} payload: {ev}");
        assert!(ev["payload"]["position"].is_u64(), "{topic} payload: {ev}");
        assert_eq!(ev["payload"]["orientation"], json!("horizontal"));
        assert_eq!(devs[&serial]["slot"], ev["payload"]["slot"], "{serial}");
    }

    let code = stack.daemon.sigterm_and_wait(Duration::from_secs(10));
    assert_eq!(code, Some(0), "stderr:\n{}", stack.daemon.stderr_text());
    let log = stack.daemon.stderr_text();
    assert!(
        log.contains("re-pushing"),
        "the re-push after the replug must be logged; stderr:\n{log}"
    );
}

#[test]
fn vdev_move_relinks_the_slot_and_publishes_moved_without_disconnecting() {
    let (mut stack, mut conn) = Stack::start();
    conn.subscribe("/deck/device/*");

    // boot: keys at its reference slot 2-3
    let devs = wait_devices(&mut conn, Duration::from_secs(10), |d| {
        d.as_object().map(|m| m.len() == 6).unwrap_or(false)
    });
    let keys = vserial(0x01fe);
    assert_eq!(devs[&keys]["slot"], json!("2-3"), "keys reference slot: {devs}");
    assert_eq!(devs[&keys]["connection"], json!("connected"));
    conn.take_events(Duration::from_millis(300));

    // MOVE the keys module to another connector on the same live transport
    let moved_at = Instant::now();
    let reply = ds_vdev::ctl::request(&stack.vdev_sock, "move keys 3-1").unwrap();
    assert!(reply[0].contains("slot=3-1"), "{reply:?}");

    // the placement rescan (≤ 1 s tick) must re-link it: /devices slot + position updated,
    // connection stays "connected", and a `moved` event carries the new slot
    let devs = wait_devices(&mut conn, Duration::from_secs(3), |d| {
        d[&keys]["slot"] == json!("3-1")
            && d[&keys]["connection"] == json!("connected")
            && d[&keys]["position"] == json!(24)
    });
    let move_elapsed = moved_at.elapsed();
    assert!(
        move_elapsed <= Duration::from_secs(2),
        "move took {move_elapsed:?}, over the 2 s budget"
    );

    let events = conn.take_events(Duration::from_millis(700));
    let topic = format!("deck/device/{keys}/moved");
    let ev = events
        .iter()
        .find(|e| e["topic"] == json!(topic))
        .unwrap_or_else(|| panic!("no moved event for {topic}; events: {events:?}"));
    assert_eq!(ev["payload"]["slot"], json!("3-1"), "{ev}");
    assert_eq!(ev["payload"]["position"], json!(24), "{ev}");
    // the move must NOT have torn the connection down
    assert_eq!(devs[&keys]["connection"], json!("connected"));

    let code = stack.daemon.sigterm_and_wait(Duration::from_secs(10));
    assert_eq!(code, Some(0), "stderr:\n{}", stack.daemon.stderr_text());
}

#[test]
fn vdev_orientation_change_publishes_orientation_and_keeps_modules_connected() {
    let (mut stack, mut conn) = Stack::start();
    conn.subscribe("/deck/device/*");
    let base = vserial(0x01f6);
    let devs = wait_devices(&mut conn, Duration::from_secs(10), |d| {
        d.as_object().map(|m| m.len() == 6).unwrap_or(false)
    });
    assert_eq!(devs[&base]["orientation"], json!("horizontal"));
    conn.take_events(Duration::from_millis(300));

    // tilt the base: the vdev broadcasts the orientation report; the daemon must publish
    // deck/device/<base>/orientation and flip every /devices entry (deck-wide re-key)
    ds_vdev::ctl::request(&stack.vdev_sock, "orientation vertical").unwrap();
    let devs = wait_devices(&mut conn, Duration::from_secs(3), |d| {
        d[&base]["orientation"] == json!("vertical")
            && d.as_object()
                .map(|m| m.values().all(|e| e["orientation"] == json!("vertical")))
                .unwrap_or(false)
    });
    assert_eq!(devs[&base]["connection"], json!("connected"));

    let events = conn.take_events(Duration::from_millis(700));
    let topic = format!("deck/device/{base}/orientation");
    assert!(
        events
            .iter()
            .any(|e| e["topic"] == json!(topic) && e["payload"]["orientation"] == json!("vertical")),
        "no orientation event; events: {events:?}"
    );

    let code = stack.daemon.sigterm_and_wait(Duration::from_secs(10));
    assert_eq!(code, Some(0), "stderr:\n{}", stack.daemon.stderr_text());
}
