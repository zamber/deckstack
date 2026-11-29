//! DS-149 integration tests: the daemon solves placement in `ds-device` and exposes it
//! via `/devices/<serial>.placement`/`placement_reason` plus the
//! `deck/device/<serial>/placement` bus topic. Driven through the REAL device loop
//! (the `ds-daemon` binary) against a ds-vdev virtual deck: boot, `move`, `orientation`,
//! `replug`.
//!
//! Expected placements are cross-checked against `tools/placement_solver.py` on the
//! embedded matrix (`crates/ds-device/assets/placement-matrix.json`, connector-cell
//! semantics) for the vdev reference set (base 1-4-4, keys 2-3, faders 1-1-3,
//! knobs 1-2-3, rollers 3-3, dial 1-3-4).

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
        let r =
            self.round(json!({"id": id, "op": "hello", "protocol": 1, "client": "ds-149-itest/1"}));
        assert_eq!(r["ok"], json!(true), "welcome: {r}");
        let id = self.id();
        let r = self.round(json!({"id": id, "op": "auth", "token": token, "scope": "admin"}));
        assert_eq!(r["ok"], json!(true), "auth: {r}");
    }

    fn get(&mut self, path: &str) -> (Value, u64) {
        let id = self.id();
        let r = self.round(json!({"id": id, "op": "get", "path": path}));
        assert_eq!(r["ok"], json!(true), "get {path}: {r}");
        (r["result"]["value"].clone(), r["rev"].as_u64().unwrap_or(0))
    }

    fn subscribe(&mut self, pattern: &str) {
        let id = self.id();
        let r = self.round(json!({"id": id, "op": "subscribe", "path": pattern}));
        assert_eq!(r["ok"], json!(true), "subscribe {pattern}: {r}");
    }

    /// Drain the events collected so far (plus any that arrive within `drain`).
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
                    break;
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

// vdev reference pids/slots (crates/ds-vdev/src/hub.rs `reference_slot`)
const BASE: u16 = 0x01f6; // slot 1-4-4
const KEYS: u16 = 0x01fe; // slot 2-3
const FADERS: u16 = 0x0200; // slot 1-1-3
const KNOBS: u16 = 0x0202; // slot 1-2-3
const ROLLERS: u16 = 0x0204; // slot 3-3
const DIAL: u16 = 0x0206; // slot 1-3-4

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

fn boot_six(conn: &mut ControlConn) -> Value {
    wait_devices(conn, Duration::from_secs(10), |d| {
        d.as_object()
            .map(|m| {
                m.len() == 6
                    && m.values().all(|e| e["connection"] == json!("connected"))
                    && m.values().all(|e| e.get("placement").is_some())
            })
            .unwrap_or(false)
    })
}

fn placement_of(devs: &Value, pid: u16) -> Value {
    devs[&vserial(pid)]["placement"].clone()
}

#[test]
fn vdev_boot_solves_placement_into_devices_entries() {
    let (mut stack, mut conn) = Stack::start();
    let devs = boot_six(&mut conn);

    // base: never placed on its own grid, with the known reason
    let base = &devs[&vserial(BASE)];
    assert_eq!(base["kind"], json!("m0-base"));
    assert_eq!(base["placement"], Value::Null);
    assert_eq!(base["placement_reason"], json!("base"));

    // reference set, horizontal 6x4 (python cross-check on the embedded matrix):
    // keys@2-3 (0,0,90), faders@1-1-3 (4,0,180); the rest cannot fit without overlap
    let grid = json!({"cols": 6, "rows": 4});
    assert_eq!(
        placement_of(&devs, KEYS),
        json!({"col": 0, "row": 0, "rot": 90, "grid": grid, "base": "horizontal"}),
        "keys: {devs}"
    );
    assert_eq!(
        placement_of(&devs, FADERS),
        json!({"col": 4, "row": 0, "rot": 180, "grid": grid, "base": "horizontal"}),
        "faders: {devs}"
    );
    for pid in [KNOBS, ROLLERS, DIAL] {
        let e = &devs[&vserial(pid)];
        assert_eq!(e["placement"], Value::Null, "{e}");
        assert!(
            e["placement_reason"]
                .as_str()
                .unwrap_or("")
                .contains("overlap"),
            "{e}"
        );
    }
    // every entry carries the orientation/base fields consistent with its placement
    for (serial, e) in devs.as_object().unwrap() {
        assert_eq!(e["orientation"], json!("horizontal"), "{serial}");
        if let Some(p) = e["placement"].as_object() {
            assert_eq!(p["grid"], grid, "{serial}");
            assert_eq!(p["base"], json!("horizontal"), "{serial}");
            let rot = p["rot"].as_i64().expect("rot is an int");
            assert!((0..360).contains(&rot) && rot % 90 == 0, "rot {rot}");
        }
    }

    let code = stack.daemon.sigterm_and_wait(Duration::from_secs(10));
    assert_eq!(code, Some(0), "stderr:\n{}", stack.daemon.stderr_text());
}

#[test]
fn vdev_move_resolves_the_deck_and_publishes_the_placement_topic() {
    let (mut stack, mut conn) = Stack::start();
    conn.subscribe("/deck/device/*");
    let devs = boot_six(&mut conn);
    assert_eq!(devs[&vserial(KEYS)]["slot"], json!("2-3"));
    conn.take_events(Duration::from_millis(300));

    // MOVE keys to another connector: the whole deck is re-solved (python cross-check:
    // keys@3-1 (3,-3,90) overhangs with 3 cells on base; knobs@1-2-3 (0,0,0) and
    // dial@1-3-4 (4,2,180) now fit; faders/rollers unplaced with overlap)
    let reply = ds_vdev::ctl::request(&stack.vdev_sock, "move keys 3-1").unwrap();
    assert!(reply[0].contains("slot=3-1"), "{reply:?}");
    let devs = wait_devices(&mut conn, Duration::from_secs(3), |d| {
        d[&vserial(KEYS)]["slot"] == json!("3-1")
            && d[&vserial(KEYS)]["placement"]["col"] == json!(3)
            && d[&vserial(KEYS)]["placement"]["row"] == json!(-3)
    });
    let grid = json!({"cols": 6, "rows": 4});
    assert_eq!(
        placement_of(&devs, KEYS),
        json!({"col": 3, "row": -3, "rot": 90, "grid": grid, "base": "horizontal"})
    );
    assert_eq!(
        placement_of(&devs, KNOBS),
        json!({"col": 0, "row": 0, "rot": 0, "grid": grid, "base": "horizontal"})
    );
    assert_eq!(
        placement_of(&devs, DIAL),
        json!({"col": 4, "row": 2, "rot": 180, "grid": grid, "base": "horizontal"})
    );
    assert_eq!(devs[&vserial(FADERS)]["placement"], Value::Null);
    assert!(devs[&vserial(FADERS)]["placement_reason"]
        .as_str()
        .unwrap_or("")
        .contains("overlap"));
    assert_eq!(devs[&vserial(ROLLERS)]["placement"], Value::Null);

    // the placement topic: the moved module republishes its placement (published before
    // the /devices commit, so it must already be queued once the state is visible)
    let events = conn.take_events(Duration::from_millis(700));
    let topic = format!("deck/device/{}/placement", vserial(KEYS));
    let ev = events
        .iter()
        .find(|e| e["topic"] == json!(topic))
        .unwrap_or_else(|| panic!("no placement event for {topic}; events: {events:?}"));
    assert_eq!(ev["payload"]["kind"], json!("keys"));
    assert_eq!(ev["payload"]["slot"], json!("3-1"));
    assert_eq!(
        ev["payload"]["placement"],
        json!({"col": 3, "row": -3, "rot": 90, "grid": {"cols": 6, "rows": 4}, "base": "horizontal"})
    );
    // devices whose placement changed because of the move also get the topic
    let knobs_topic = format!("deck/device/{}/placement", vserial(KNOBS));
    assert!(
        events
            .iter()
            .any(|e| e["topic"] == json!(knobs_topic)
                && e["payload"]["placement"]["col"] == json!(0)),
        "no placement event for {knobs_topic}; events: {events:?}"
    );

    let code = stack.daemon.sigterm_and_wait(Duration::from_secs(10));
    assert_eq!(code, Some(0), "stderr:\n{}", stack.daemon.stderr_text());
}

#[test]
fn vdev_orientation_vertical_transposes_the_grid_and_republishes_placement() {
    let (mut stack, mut conn) = Stack::start();
    conn.subscribe("/deck/device/*");
    let devs = boot_six(&mut conn);
    let base = vserial(BASE);
    assert_eq!(devs[&base]["orientation"], json!("horizontal"));
    conn.take_events(Duration::from_millis(300));

    // tilt the base: vertical transposes the grid to 4x6, (c,r)->(r,5-c), rot+90
    // (DS-137); python cross-check on the reference set: keys@2-3 (0,3,180),
    // faders@1-1-3 (0,0,270)
    ds_vdev::ctl::request(&stack.vdev_sock, "orientation vertical").unwrap();
    let devs = wait_devices(&mut conn, Duration::from_secs(3), |d| {
        d[&base]["orientation"] == json!("vertical")
            && d.as_object()
                .map(|m| {
                    m.values().all(|e| e["orientation"] == json!("vertical"))
                        && m.values().all(|e| {
                            e["placement"].is_null()
                                || (e["placement"]["grid"] == json!({"cols": 4, "rows": 6})
                                    && e["placement"]["base"] == json!("vertical"))
                        })
                })
                .unwrap_or(false)
    });
    let grid = json!({"cols": 4, "rows": 6});
    assert_eq!(
        placement_of(&devs, KEYS),
        json!({"col": 0, "row": 3, "rot": 180, "grid": grid, "base": "vertical"}),
        "keys: {devs}"
    );
    assert_eq!(
        placement_of(&devs, FADERS),
        json!({"col": 0, "row": 0, "rot": 270, "grid": grid, "base": "vertical"}),
        "faders: {devs}"
    );
    assert_eq!(devs[&base]["placement"], Value::Null);
    assert_eq!(devs[&base]["placement_reason"], json!("base"));

    let events = conn.take_events(Duration::from_millis(700));
    let orient_topic = format!("deck/device/{base}/orientation");
    assert!(
        events.iter().any(|e| e["topic"] == json!(orient_topic)
            && e["payload"]["orientation"] == json!("vertical")),
        "no orientation event; events: {events:?}"
    );
    let keys_topic = format!("deck/device/{}/placement", vserial(KEYS));
    let ev = events
        .iter()
        .find(|e| e["topic"] == json!(keys_topic))
        .unwrap_or_else(|| panic!("no placement event for {keys_topic}; events: {events:?}"));
    assert_eq!(
        ev["payload"]["placement"],
        json!({"col": 0, "row": 3, "rot": 180, "grid": {"cols": 4, "rows": 6}, "base": "vertical"})
    );

    let code = stack.daemon.sigterm_and_wait(Duration::from_secs(10));
    assert_eq!(code, Some(0), "stderr:\n{}", stack.daemon.stderr_text());
}

#[test]
fn vdev_replug_republishes_placement_for_every_module() {
    let (mut stack, mut conn) = Stack::start();
    conn.subscribe("/deck/device/*");
    boot_six(&mut conn);
    conn.take_events(Duration::from_millis(300));

    let reply = ds_vdev::ctl::request(&stack.vdev_sock, "replug").unwrap();
    assert!(reply[0].contains("replug requested"), "{reply:?}");

    // after the replug every module reconnects and republishes its placement
    let keys_topic = format!("deck/device/{}/placement", vserial(KEYS));
    let faders_topic = format!("deck/device/{}/placement", vserial(FADERS));
    let mut all_events: Vec<Value> = Vec::new();
    let mut ok = false;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        let (devs, _rev) = conn.get("/devices");
        all_events.extend(conn.take_events(Duration::from_millis(150)));
        let all_connected = devs
            .as_object()
            .map(|m| m.len() == 6 && m.values().all(|e| e["connection"] == json!("connected")))
            .unwrap_or(false);
        // the disconnect phase publishes placement:null; the reconnect phase must have
        // republished a real placement for the placeable modules (in the vdev reference
        // set only keys + faders fit, the rest overlap) — after the last disconnect event
        let last_disc = all_events
            .iter()
            .rposition(|e| e["topic"].as_str().unwrap_or("").ends_with("/disconnected"));
        let republished = |topic: &str| {
            last_disc.is_some_and(|d| {
                all_events
                    .iter()
                    .skip(d + 1)
                    .any(|e| e["topic"] == json!(topic) && !e["payload"]["placement"].is_null())
            })
        };
        if all_connected && republished(&keys_topic) && republished(&faders_topic) {
            ok = true;
            break;
        }
    }
    all_events.extend(conn.take_events(Duration::from_millis(300)));
    assert!(
        ok,
        "after replug not every module republished placement within 5 s; events: {all_events:?}"
    );
    // the disconnect phase republishes placement:null too — assert on the post-reconnect
    // publication (placement non-null for a module, reason "base" for the base)
    let ev = all_events
        .iter()
        .find(|e| e["topic"] == json!(keys_topic) && !e["payload"]["placement"].is_null())
        .expect("keys placement event with a placement after replug");
    assert_eq!(ev["payload"]["kind"], json!("keys"));
    assert_eq!(
        ev["payload"]["placement"],
        json!({"col": 0, "row": 0, "rot": 90, "grid": {"cols": 6, "rows": 4}, "base": "horizontal"})
    );
    // DS-163: the base payload never changes across a replug (always placement:null +
    // reason "base"), so change-detected emission must NOT republish it — zero base
    // placement events in the post-replug window.
    let base_topic = format!("deck/device/{}/placement", vserial(BASE));
    assert!(
        !all_events.iter().any(|e| e["topic"] == json!(base_topic)),
        "base placement republished despite an unchanged payload; events: {all_events:?}"
    );
    // and the disconnect phase did publish placement:null + "disconnected"
    assert!(
        all_events.iter().any(|e| e["topic"] == json!(keys_topic)
            && e["payload"]["placement"].is_null()
            && e["payload"]["reason"] == json!("disconnected")),
        "no disconnect-phase placement event for keys; events: {all_events:?}"
    );

    let code = stack.daemon.sigterm_and_wait(Duration::from_secs(10));
    assert_eq!(code, Some(0), "stderr:\n{}", stack.daemon.stderr_text());
}

#[test]
fn ds163_idle_deck_emits_zero_placement_events_and_stable_rev() {
    let (mut stack, mut conn) = Stack::start();
    conn.subscribe("/deck/device/*");
    conn.subscribe("/devices");
    let devs = boot_six(&mut conn);
    // let the boot commits settle, then confirm the deck is rev-quiet while idle
    std::thread::sleep(Duration::from_millis(800));
    let (_devs, rev_before) = conn.get("/devices");
    let events = conn.take_events(Duration::from_millis(500));
    assert!(
        events
            .iter()
            .all(|e| !e["topic"].as_str().unwrap_or("").ends_with("/placement")),
        "placement events while idle: {events:?}"
    );
    assert!(
        events.iter().all(|e| e["path"].is_null()),
        "idle deck bumped rev (state event on /devices): {events:?}"
    );
    assert_eq!(devs[&vserial(BASE)]["placement_reason"], json!("base"));

    // Re-emit duplicate lifecycle events through the IPC `emit` op: same serial, same
    // connection state, same orientation. The registrar re-solves, but DS-163
    // change-detection must suppress every placement/orientation event and the committer
    // must not bump rev (nothing went dirty).
    let keys_serial = vserial(KEYS);
    let base_serial = vserial(BASE);
    for topic in [
        format!("deck/device/{keys_serial}/connected"),
        format!("deck/device/{base_serial}/connected"),
        format!("deck/device/{base_serial}/orientation"),
    ] {
        let payload = if topic.ends_with("/orientation") {
            json!({"orientation": "horizontal"})
        } else {
            json!({})
        };
        let id = conn.id();
        let r = conn.round(json!({"id": id, "op": "emit", "topic": topic, "payload": payload}));
        assert_eq!(r["ok"], json!(true), "emit {topic}: {r}");
    }

    let events = conn.take_events(Duration::from_millis(700));
    let placement_events: Vec<&Value> = events
        .iter()
        .filter(|e| e["topic"].as_str().unwrap_or("").ends_with("/placement"))
        .collect();
    assert!(
        placement_events.is_empty(),
        "duplicate lifecycle events republished placement: {events:?}"
    );
    // the only orientation event delivered is the one this test emitted itself
    let orient_topic = format!("deck/device/{base_serial}/orientation");
    let orientation_events = events
        .iter()
        .filter(|e| e["topic"] == json!(orient_topic))
        .count();
    assert_eq!(
        orientation_events, 1,
        "duplicate orientation event republished: {events:?}"
    );
    let (_devs2, rev_after) = conn.get("/devices");
    assert_eq!(
        rev_before, rev_after,
        "duplicate lifecycle events bumped rev while idle; events: {events:?}"
    );

    // the router telemetry sampler publishes /telemetry/router within ~1 s; at this low
    // rate nothing is shed
    let mut router = Value::Null;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        let (v, _rev) = conn.get("/telemetry/router");
        if v.is_object() {
            router = v;
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(
        router.is_object(),
        "/telemetry/router not published within 5 s"
    );
    assert!(
        router["events_emitted"].as_u64().unwrap_or(0) > 0,
        "router counted no events: {router}"
    );
    assert_eq!(
        router["events_shed"],
        json!(0),
        "nothing shed at idle: {router}"
    );
    assert_eq!(
        router["storm_windows"],
        json!(0),
        "no storm windows: {router}"
    );

    let code = stack.daemon.sigterm_and_wait(Duration::from_secs(10));
    assert_eq!(code, Some(0), "stderr:\n{}", stack.daemon.stderr_text());
}
