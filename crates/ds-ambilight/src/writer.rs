//! The LED writer: a latest-wins offer slot drained at `writer_hz`, writing ONE
//! `set` transaction per drained frame through the daemon control socket
//! (via `ds-client`). Port of salon-deck's `ColourWriter`:
//!
//! - newest offer replaces any undrained one (no queue of stale colours);
//! - unchanged values (all channels within `change_threshold`) are skipped;
//! - at most `max_sets_per_frame` ops per drain (the rest go on the next frame);
//! - **only LED/backlight paths are ever written** — checked again at write time
//!   (`is_led_path` / `is_backlight_path`), so the helper cannot mutate other state.

use crate::color::{hex, Rgb};
use crate::config::{is_backlight_path, is_led_path};
use crate::{log_debug, log_warn};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// One drained frame: the LED offers plus the screen-backlight values.
#[derive(Debug, Clone)]
pub struct FramePlan {
    /// (path, colour, brightness) per resolved LED control.
    pub leds: Vec<(String, Rgb, u8)>,
    /// (path, brightness) per resolved screen-backlight target (keys/<n>/brightness,
    /// dial/brightness — e.g. from a `keys`/`dial` selector, DS-159).
    pub backlights: Vec<(String, u8)>,
    /// Value for every `screen_backlight_paths` entry (already floored).
    pub screen_brightness: u8,
}

/// The coalesced writer. Cloneable handle around the shared slot.
#[derive(Clone)]
pub struct LedWriter {
    inner: Arc<Mutex<WriterInner>>,
}

struct WriterInner {
    slot: Option<FramePlan>,
    last: HashMap<String, Value>,
    client: ds_client::Client,
    change_threshold: u8,
    min_led_brightness: u8,
    min_screen_brightness: u8,
    backlight_paths: Vec<String>,
    max_sets_per_frame: usize,
    /// DS-165 hard cap: at most `max_writes_per_sec` state writes per rolling second.
    max_writes_per_sec: usize,
    /// Timestamps of writes in the current rolling 1 s window.
    write_times: VecDeque<Instant>,
    /// Counters for logs/tests.
    frames: u64,
    sets: u64,
    skipped: u64,
    /// Writes dropped by the per-second cap (DS-165 storm guard).
    dropped: u64,
}

/// The LED value written to an led path (`schemas/state.json` `ledControl.led`).
pub fn led_value(c: Rgb, brightness: u8) -> Value {
    json!({"mode": "static", "color": hex(c), "brightness": brightness})
}

/// Inverse of [`led_value`] for re-queueing unwritten remainder items.
fn parse_hex_value(v: &Value) -> (Rgb, u8) {
    let c = v["color"]
        .as_str()
        .and_then(crate::color::parse_hex)
        .unwrap_or(Rgb(0, 0, 0));
    let b = v["brightness"].as_u64().unwrap_or(0) as u8;
    (c, b)
}

/// `deck_backlight.changed(last, rgb, threshold)`: an LED value counts as changed
/// only when a channel (or the brightness) moved more than `threshold`; numeric
/// (backlight) values compare exactly.
fn value_changed(prev: &Value, new: &Value, threshold: u8) -> bool {
    if let (Some(a), Some(b)) = (prev.as_u64(), new.as_u64()) {
        return a != b;
    }
    let (Some(pc), Some(nc)) = (
        prev.get("color").and_then(Value::as_str),
        new.get("color").and_then(Value::as_str),
    ) else {
        return prev != new;
    };
    let (Some(pa), Some(na)) = (prev["brightness"].as_u64(), new["brightness"].as_u64()) else {
        return prev != new;
    };
    if pa.abs_diff(na) > u64::from(threshold) {
        return true;
    }
    match (crate::color::parse_hex(pc), crate::color::parse_hex(nc)) {
        (Some(p), Some(n)) => {
            p.0.abs_diff(n.0) > threshold
                || p.1.abs_diff(n.1) > threshold
                || p.2.abs_diff(n.2) > threshold
        }
        _ => pc != nc,
    }
}

impl LedWriter {
    /// Wrap an already-connected, authenticated control-plane client.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        client: ds_client::Client,
        change_threshold: u8,
        min_led_brightness: u8,
        min_screen_brightness: u8,
        backlight_paths: Vec<String>,
        max_sets_per_frame: usize,
        max_writes_per_sec: u32,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(WriterInner {
                slot: None,
                last: HashMap::new(),
                client,
                change_threshold,
                min_led_brightness,
                min_screen_brightness,
                backlight_paths,
                max_sets_per_frame,
                max_writes_per_sec: max_writes_per_sec.max(1) as usize,
                write_times: VecDeque::new(),
                frames: 0,
                sets: 0,
                skipped: 0,
                dropped: 0,
            })),
        }
    }

    /// Update tunables after a config reload (DS-165).
    pub fn update_params(
        &self,
        change_threshold: u8,
        min_led_brightness: u8,
        min_screen_brightness: u8,
        backlight_paths: Vec<String>,
        max_sets_per_frame: usize,
        max_writes_per_sec: u32,
    ) {
        let mut i = self.inner.lock().unwrap();
        i.change_threshold = change_threshold;
        i.min_led_brightness = min_led_brightness;
        i.min_screen_brightness = min_screen_brightness;
        i.backlight_paths = backlight_paths;
        i.max_sets_per_frame = max_sets_per_frame.max(1);
        i.max_writes_per_sec = max_writes_per_sec.max(1) as usize;
    }

    /// Store the newest plan, replacing any undrained one (latest-wins).
    pub fn offer(&self, plan: FramePlan) {
        let mut inner = self.inner.lock().unwrap();
        inner.slot = Some(plan);
    }

    /// Drain the pending plan into at most one `set` transaction. Returns the number
    /// of ops written. Blocking (ds-client is sync) — call from `spawn_blocking` or
    /// the dedicated drain task. Items beyond `max_sets_per_frame` stay pending for
    /// the next drain (the python `ColourWriter` behaves the same way).
    pub fn drain_once(&self) -> Result<usize, String> {
        let mut inner = self.inner.lock().unwrap();
        let Some(plan) = inner.slot.take() else {
            return Ok(0);
        };
        inner.frames += 1;
        // Build the full write list first: (path, value), LED paths then backlights.
        let mut todo: Vec<(String, Value)> = Vec::new();
        for (path, color, bri) in &plan.leds {
            let bri = (*bri).max(inner.min_led_brightness);
            todo.push((path.clone(), led_value(*color, bri)));
        }
        for (path, bri) in &plan.backlights {
            let bri = (*bri).max(inner.min_screen_brightness);
            todo.push((path.clone(), json!(bri)));
        }
        let screen = plan.screen_brightness.max(inner.min_screen_brightness);
        for path in &inner.backlight_paths {
            todo.push((path.clone(), json!(screen)));
        }
        // Defense in depth: only LED/backlight paths may ever be written.
        for (path, _) in &todo {
            if !is_led_path(path) && !is_backlight_path(path) {
                return Err(format!("refusing to write non-LED path {path:?}"));
            }
        }
        let mut ops: Vec<Value> = Vec::new();
        let mut remaining: Vec<(String, Value)> = Vec::new();
        // DS-165: prune the rolling 1 s write window once per drain
        let now = Instant::now();
        while inner
            .write_times
            .front()
            .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(1))
        {
            inner.write_times.pop_front();
        }
        for (path, value) in todo {
            // deck_backlight.changed: skip when every channel moved less than the
            // threshold (exact compare for the numeric backlight paths)
            let changed = match inner.last.get(&path) {
                Some(prev) => value_changed(prev, &value, inner.change_threshold),
                None => true,
            };
            if !changed {
                inner.skipped += 1;
                continue;
            }
            // DS-165 hard cap: at most max_writes_per_sec writes per rolling second;
            // dropped writes are counted and NOT marked as written, so a later drain
            // retries them (a flapping placement cannot turn into a write storm)
            if inner.write_times.len() + ops.len() >= inner.max_writes_per_sec {
                inner.dropped += 1;
                log_debug!(
                    "ds-ambilight: write cap {} /s reached, dropping set {} (dropped={})",
                    inner.max_writes_per_sec,
                    path,
                    inner.dropped
                );
                continue;
            }
            if ops.len() >= inner.max_sets_per_frame {
                remaining.push((path, value));
                continue;
            }
            ops.push(json!({"op": "set", "path": path, "value": value.clone()}));
            inner.last.insert(path, value);
        }
        if !remaining.is_empty() {
            // keep the unwritten remainder pending (split leds/backlights back out)
            let mut leds = Vec::new();
            let mut backlights = Vec::new();
            for (path, value) in remaining {
                if is_led_path(&path) {
                    let c = parse_hex_value(&value);
                    leds.push((path, c.0, c.1));
                } else if is_backlight_path(&path) {
                    backlights.push((path, value.as_u64().unwrap_or(0) as u8));
                }
            }
            inner.slot = Some(FramePlan {
                leds,
                backlights,
                screen_brightness: plan.screen_brightness,
            });
        }
        if ops.is_empty() {
            return Ok(0);
        }
        // one transaction per drained frame
        let resp = match inner.client.set(json!(ops), None) {
            Ok(r) => r,
            Err(e) => {
                log_warn!("ds-ambilight: set failed: {e}");
                return Err(format!("set failed: {e}"));
            }
        };
        if resp.get("ok") != Some(&Value::Bool(true)) {
            log_warn!("ds-ambilight: set not ok: {resp}");
            return Err(format!("set not ok: {resp}"));
        }
        inner.sets += ops.len() as u64;
        let now = Instant::now();
        for _ in 0..ops.len() {
            inner.write_times.push_back(now);
        }
        log_debug!(
            "ds-ambilight: drained {} op(s), skipped {}, dropped {} (cap {} /s)",
            ops.len(),
            inner.skipped,
            inner.dropped,
            inner.max_writes_per_sec
        );
        Ok(ops.len())
    }

    /// Forget the last-written values (a resync re-sends them).
    pub fn invalidate(&self) {
        self.inner.lock().unwrap().last.clear();
    }

    /// Counters `(frames, sets, skipped, dropped)` for logs/tests.
    pub fn counters(&self) -> (u64, u64, u64, u64) {
        let i = self.inner.lock().unwrap();
        (i.frames, i.sets, i.skipped, i.dropped)
    }

    /// Writes dropped by the per-second cap so far (DS-165).
    pub fn dropped_writes(&self) -> u64 {
        self.inner.lock().unwrap().dropped
    }

    /// The drain loop: every `1/writer_hz` seconds, drain the slot. Runs until the
    /// runtime shuts down; each drain does the (blocking) control-plane call on a
    /// blocking thread so the async loop is never stalled by the socket.
    pub async fn run_drain_loop(self, writer_hz: f64) {
        let period = Duration::from_secs_f64(1.0 / writer_hz.max(1.0));
        let mut tick = tokio::time::interval(period);
        loop {
            tick.tick().await;
            let this = self.clone();
            let _ = tokio::task::spawn_blocking(move || this.drain_once()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn led_value_matches_the_state_schema() {
        let v = led_value(Rgb(0x33, 0x66, 0xff), 80);
        assert_eq!(
            v,
            json!({"mode": "static", "color": "#3366ff", "brightness": 80})
        );
        // the pattern from schemas/state.json: ^#[0-9a-fA-F]{6}$
        let c = v["color"].as_str().unwrap();
        assert!(
            c.starts_with('#') && c.len() == 7 && c[1..].chars().all(|ch| ch.is_ascii_hexdigit())
        );
        assert!((0..=100).contains(&v["brightness"].as_u64().unwrap()));
    }
}
