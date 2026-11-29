//! DS-159 placement client: keeps a live `serial -> placement` map from the daemon's
//! `/devices` state plus the `deck/device/*` lifecycle topics, following the consumer
//! contract (`docs/contracts/consumers.md` §3, `docs/contracts/placement.md` §1/§7/§9):
//!
//! - subscribe `/devices` (state events) and `/deck/device/*` (topic events) on the
//!   control socket;
//! - **pool** events ~75 ms of quiet per burst (the DS-128 debounce pattern) — one
//!   `get /devices` resync per burst, never per event;
//! - republish the map with a bumped version so consumers re-resolve their selectors.
//!
//! Reattach/reseat/orientation/replug therefore remap automatically: a `moved` module
//! changes slot, an orientation event transposes the grid deck-wide, a replug drops
//! the serial to `disconnected` and the reconnecting one takes the cell.

use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The daemon-solved placement of one module (`/devices/<serial>.placement`).
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub col: i64,
    pub row: i64,
    pub rot: u32,
    pub cols: u32,
    pub rows: u32,
    pub base: String,
}

/// One `/devices` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceEntry {
    pub serial: String,
    pub kind: String,
    pub slot: Option<String>,
    pub position: Option<u64>,
    pub orientation: Option<String>,
    pub connection: String,
    pub placement: Option<Placement>,
}

/// The live map: serial → device entry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlacementMap {
    pub devices: HashMap<String, DeviceEntry>,
}

impl PlacementMap {
    /// Build from a `get /devices` reply value.
    pub fn from_devices(v: &Value) -> Self {
        let mut devices = HashMap::new();
        if let Some(obj) = v.as_object() {
            for (serial, dev) in obj {
                let placement = dev.get("placement").and_then(|p| {
                    if p.is_null() {
                        return None;
                    }
                    Some(Placement {
                        col: p.get("col").and_then(Value::as_i64).unwrap_or(0),
                        row: p.get("row").and_then(Value::as_i64).unwrap_or(0),
                        rot: p.get("rot").and_then(Value::as_u64).unwrap_or(0) as u32,
                        cols: p
                            .get("grid")
                            .and_then(|g| g.get("cols"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as u32,
                        rows: p
                            .get("grid")
                            .and_then(|g| g.get("rows"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as u32,
                        base: p
                            .get("base")
                            .and_then(Value::as_str)
                            .unwrap_or("horizontal")
                            .to_string(),
                    })
                });
                devices.insert(
                    serial.clone(),
                    DeviceEntry {
                        serial: serial.clone(),
                        kind: dev
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        slot: dev.get("slot").and_then(Value::as_str).map(str::to_string),
                        position: dev.get("position").and_then(Value::as_u64),
                        orientation: dev
                            .get("orientation")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        connection: dev
                            .get("connection")
                            .and_then(Value::as_str)
                            .unwrap_or("connected")
                            .to_string(),
                        placement,
                    },
                );
            }
        }
        Self { devices }
    }

    pub fn base(&self) -> Option<&DeviceEntry> {
        self.devices.values().find(|d| d.kind == "m0-base")
    }

    /// Deck-wide orientation from the base entry.
    pub fn orientation(&self) -> Option<&str> {
        self.base().and_then(|b| b.orientation.as_deref())
    }
}

struct Shared {
    map: RwLock<PlacementMap>,
    version: AtomicU64,
}

/// Handle to the live placement map; cheap to clone, safe to share across threads.
pub struct PlacementClient {
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

/// Debounce window: pool device events for this long before one `/devices` resync.
pub const POOL_WINDOW: Duration = Duration::from_millis(75);

fn connect(socket: &Path, token_file: &Path) -> Result<ds_client::Client, String> {
    let mut c = ds_client::Client::connect(socket).map_err(|e| e.to_string())?;
    c.hello("ds-ambilight-placement")
        .map_err(|e| e.to_string())?;
    c.authenticate_token_file(Some(token_file))
        .map_err(|e| e.to_string())?;
    Ok(c)
}

/// Fetch the map plus the daemon rev the snapshot was taken at (used as the
/// subscription replay point so no event between the initial get and the subscribe
/// can be missed).
fn fetch_map(client: &mut ds_client::Client) -> Result<(PlacementMap, u64), String> {
    let resp = client.get("/devices", None).map_err(|e| e.to_string())?;
    let value = resp
        .get("result")
        .and_then(|r| r.get("value"))
        .ok_or_else(|| format!("no result.value in get /devices reply: {resp}"))?;
    let rev = resp
        .get("rev")
        .and_then(Value::as_u64)
        .or_else(|| {
            resp.get("result")
                .and_then(|r| r.get("rev"))
                .and_then(Value::as_u64)
        })
        .unwrap_or(0);
    Ok((PlacementMap::from_devices(value), rev))
}

impl PlacementClient {
    /// Connect, take the initial map, and spawn the watcher + pooler threads.
    pub fn start(socket: &Path, token_file: &Path) -> Result<Self, String> {
        let mut c = connect(socket, token_file)?;
        let (map, rev0) = fetch_map(&mut c)?;
        let shared = Arc::new(Shared {
            map: RwLock::new(map),
            version: AtomicU64::new(1),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<Value>();
        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let _ = rev0; // snapshot rev; replay not needed — the pooler resyncs after
                      // the watcher's subscribe handshake, so nothing is missed

        let w_socket = socket.to_path_buf();
        let w_token = token_file.to_path_buf();
        let w_stop = stop.clone();
        let watcher = std::thread::Builder::new()
            .name("ds-antilight-placement-watch".into())
            .spawn(move || watcher_loop(&w_socket, &w_token, tx, ready_tx, w_stop))
            .map_err(|e| e.to_string())?;

        let p_socket = socket.to_path_buf();
        let p_token = token_file.to_path_buf();
        let p_stop = stop.clone();
        let p_shared = shared.clone();
        let pooler = std::thread::Builder::new()
            .name("ds-ambilight-placement-pool".into())
            .spawn(move || pooler_loop(&p_socket, &p_token, rx, ready_rx, p_shared, p_stop))
            .map_err(|e| e.to_string())?;

        Ok(Self {
            shared,
            stop,
            handles: vec![watcher, pooler],
        })
    }

    /// Current (version, map). The version bumps on every pooled republish.
    pub fn current(&self) -> (u64, PlacementMap) {
        let v = self.shared.version.load(Ordering::Acquire);
        let m = self.shared.map.read().unwrap().clone();
        (v, m)
    }

    pub fn version(&self) -> u64 {
        self.shared.version.load(Ordering::Acquire)
    }

    pub fn map(&self) -> PlacementMap {
        self.shared.map.read().unwrap().clone()
    }
}

impl Drop for PlacementClient {
    fn drop(&mut self) {
        // Signal stop but do NOT join: the watcher can be blocked inside `watch()` on a
        // live connection and only notices the flag after the next event or disconnect
        // (e.g. when the daemon goes away). Detached threads exit on their own.
        self.stop.store(true, Ordering::Release);
        self.handles.clear();
    }
}

/// Watcher thread: subscribe `/deck/device/*` (topics) then block in
/// `watch("/devices", …)` — events from both subscriptions arrive on one connection
/// and are forwarded raw to the pooler.
fn watcher_loop(
    socket: &Path,
    token_file: &Path,
    tx: mpsc::Sender<Value>,
    ready_tx: mpsc::Sender<()>,
    stop: Arc<AtomicBool>,
) {
    loop {
        if stop.load(Ordering::Acquire) {
            return;
        }
        let mut client = match connect(socket, token_file) {
            Ok(c) => c,
            Err(_) => {
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
        };
        if client.subscribe("/deck/device/*", None).is_err() {
            std::thread::sleep(Duration::from_millis(300));
            continue;
        }
        // signal "subscribed" so the pooler resyncs once AFTER this point (no event
        // between the initial snapshot and now can be missed)
        let _ = ready_tx.send(());
        let tx2 = tx.clone();
        let r = client.watch("/devices", None, None, &mut move |ev| {
            let _ = tx2.send(ev.clone());
        });
        if r.is_err() && !stop.load(Ordering::Acquire) {
            // connection dropped (e.g. daemon restart / replug storm): reconnect
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

/// Pooler thread: block for the first event of a burst, keep draining until
/// [`POOL_WINDOW`] of quiet, then do ONE `get /devices` resync and republish.
fn pooler_loop(
    socket: &Path,
    token_file: &Path,
    rx: mpsc::Receiver<Value>,
    ready_rx: mpsc::Receiver<()>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
) {
    let mut client = connect(socket, token_file).ok();
    fn resync(
        socket: &Path,
        token_file: &Path,
        client: &mut Option<ds_client::Client>,
    ) -> Option<PlacementMap> {
        if client.is_none() {
            *client = connect(socket, token_file).ok();
        }
        match client.as_mut().and_then(|c| fetch_map(c).ok()) {
            Some((m, _)) => Some(m),
            None => {
                *client = connect(socket, token_file).ok();
                client
                    .as_mut()
                    .and_then(|c| fetch_map(c).ok())
                    .map(|(m, _)| m)
            }
        }
    }
    loop {
        if stop.load(Ordering::Acquire) {
            return;
        }
        // wait until the watcher has (re)subscribed, then resync once — this covers
        // everything up to this point, so the blocking watch below misses nothing
        if ready_rx.recv().is_err() {
            return; // watcher gone for good
        }
        if let Some(map) = resync(socket, token_file, &mut client) {
            *shared.map.write().unwrap() = map;
            shared.version.fetch_add(1, Ordering::AcqRel);
        }
        // now block for event bursts
        loop {
            if stop.load(Ordering::Acquire) {
                return;
            }
            if rx.recv().is_err() {
                break; // watcher connection dropped -> wait for re-subscribe
            }
            let deadline = Instant::now() + POOL_WINDOW;
            loop {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                match rx.recv_timeout(deadline - now) {
                    Ok(_) => continue, // burst continues
                    Err(mpsc::RecvTimeoutError::Timeout) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
            // one /devices resync per burst (consumers.md §3)
            if let Some(map) = resync(socket, token_file, &mut client) {
                *shared.map.write().unwrap() = map;
                shared.version.fetch_add(1, Ordering::AcqRel);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn map_builds_from_devices_value() {
        let v = json!({
            "MHKB03AA221252301767": {
                "kind": "knobs", "pid": 514, "slot": "1-4-3", "position": 78,
                "orientation": "horizontal", "connection": "connected",
                "placement": {"col": 4, "row": 0, "rot": 90,
                              "grid": {"cols": 6, "rows": 4}, "base": "horizontal"}
            },
            "OLD": {"kind": "knobs", "slot": "1-2-3", "connection": "disconnected",
                    "placement": null, "placement_reason": "disconnected"},
            "BASE": {"kind": "m0-base", "slot": "1-4-4", "connection": "connected",
                     "orientation": "horizontal", "placement": null}
        });
        let m = PlacementMap::from_devices(&v);
        assert_eq!(m.devices.len(), 3);
        let k = &m.devices["MHKB03AA221252301767"];
        assert_eq!(k.kind, "knobs");
        assert_eq!(k.slot.as_deref(), Some("1-4-3"));
        let p = k.placement.as_ref().unwrap();
        assert_eq!((p.col, p.row, p.rot), (4, 0, 90));
        assert_eq!((p.cols, p.rows), (6, 4));
        assert_eq!(p.base, "horizontal");
        assert!(m.devices["OLD"].placement.is_none());
        assert_eq!(m.devices["OLD"].connection, "disconnected");
        assert_eq!(m.base().unwrap().serial, "BASE");
        assert_eq!(m.orientation(), Some("horizontal"));
    }

    #[test]
    fn vertical_grid_is_kept_as_published() {
        // the daemon already transposes for vertical bases (placement.md §9)
        let v = json!({
            "BASE": {"kind": "m0-base", "orientation": "vertical", "connection": "connected"},
            "KEYS": {"kind": "keys", "slot": "2-3", "connection": "connected",
                     "placement": {"col": 0, "row": 3, "rot": 180,
                                   "grid": {"cols": 4, "rows": 6}, "base": "vertical"}}
        });
        let m = PlacementMap::from_devices(&v);
        assert_eq!(m.orientation(), Some("vertical"));
        let p = m.devices["KEYS"].placement.as_ref().unwrap();
        assert_eq!((p.cols, p.rows), (4, 6));
        assert_eq!(p.base, "vertical");
    }

    #[test]
    fn pool_window_is_the_contract_75ms() {
        assert_eq!(POOL_WINDOW, Duration::from_millis(75));
    }
}
