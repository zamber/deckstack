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
use crate::{log_debug, log_info, log_warn};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// DS-183/DS-194: watchdog — if the last successful control round-trip is older
/// than this, the next drain first runs one cheap liveness op (`get /meta`); only
/// when that fails does it proactively reconnect instead of waiting for a write
/// to fail.
const WATCHDOG: Duration = Duration::from_secs(30);
/// DS-183: backoff after a failed reconnect+retry: 2 s, doubling to 30 s max.
const BACKOFF_MIN: Duration = Duration::from_secs(2);
const BACKOFF_MAX: Duration = Duration::from_secs(30);

/// DS-183 reconnect context for the control-socket client: where to reconnect to,
/// what to re-auth with, which subscriptions to re-establish, and the outage state
/// (one warn per outage, backoff window, last-ok instant for the watchdog).
struct ReconnectCtx {
    socket: PathBuf,
    token_file: PathBuf,
    subscriptions: Vec<String>,
    last_ok: Option<Instant>,
    backoff: Duration,
    backoff_until: Option<Instant>,
    /// true while an outage warn is active (logged once per outage, not per tick)
    outage: bool,
}

/// io-like client errors (broken pipe / reset / closed / unreachable) — the only ones
/// that justify a reconnect+retry; server errors (E_CONFLICT…) are returned as-is.
fn is_io_like(e: &ds_client::ClientError) -> bool {
    matches!(
        e,
        ds_client::ClientError::Protocol(_) | ds_client::ClientError::Unreachable { .. }
    )
}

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
    /// DS-183: reconnect context (set from main via [`LedWriter::set_reconnect_ctx`]).
    reconnect: Option<ReconnectCtx>,
    change_threshold: u8,
    min_led_brightness: u8,
    min_screen_brightness: u8,
    backlight_paths: Vec<String>,
    max_sets_per_frame: usize,
    /// DS-165 hard cap: at most `max_writes_per_sec` state writes per rolling second.
    max_writes_per_sec: usize,
    /// DS-187: quantize backlight brightness to steps of this before writing.
    brightness_step: u8,
    /// DS-187: write a quantized backlight value only when it moved at least this
    /// far from the last written value (numeric paths used to compare exactly, so
    /// ±1 capture noise flickered the deck backlight in a loop).
    brightness_min_delta: u8,
    /// DS-190: hysteresis in raw units — keep the last written bucket while the raw
    /// value stays within this distance of the raw value that produced it.
    brightness_hysteresis: u8,
    /// Raw (pre-quantization) brightness per backlight path at the last write.
    last_raw: HashMap<String, u8>,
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

/// DS-183 resilience methods on the writer's inner state.
impl WriterInner {
    /// Fresh `hello` + `auth` connection to the daemon control socket.
    fn connect_auth(socket: &Path, token_file: &Path) -> Result<ds_client::Client, String> {
        let mut c = ds_client::Client::connect(socket).map_err(|e| e.to_string())?;
        c.hello("ds-ambilight/0.1.0").map_err(|e| e.to_string())?;
        c.authenticate_token_file(Some(token_file))
            .map_err(|e| e.to_string())?;
        Ok(c)
    }

    /// Drop the current (dead) client and open a fresh one: connect + hello + auth +
    /// re-establish every registered subscription. Updates `last_ok`.
    fn do_reconnect(&mut self) -> Result<(), String> {
        let (socket, token_file, subs) = match &self.reconnect {
            Some(rc) => (
                rc.socket.clone(),
                rc.token_file.clone(),
                rc.subscriptions.clone(),
            ),
            None => return Err("no reconnect context".into()),
        };
        let mut c = Self::connect_auth(&socket, &token_file)?;
        for s in &subs {
            c.subscribe(s, None).map_err(|e| e.to_string())?;
        }
        self.client = c;
        if let Some(rc) = &mut self.reconnect {
            rc.last_ok = Some(Instant::now());
        }
        // DS-192: the daemon rebuilds /controls from client writes only, so after a
        // daemon restart every LED/backlight path is gone until re-written (until
        // then the device firmware runs its default rainbow animation). Drop the
        // skip-unchanged cache — `last` plus the DS-190 raw hysteresis `last_raw` —
        // so the next drain re-sends every tracked value exactly once. One info
        // line, never per-value (storm rules DS-163..166).
        let tracked = self.last.len();
        self.last.clear();
        self.last_raw.clear();
        log_info!("ds-antilight: control reconnected; re-sending {tracked} tracked value(s)");
        Ok(())
    }

    fn in_backoff(&self) -> bool {
        self.reconnect
            .as_ref()
            .and_then(|r| r.backoff_until)
            .is_some_and(|t| Instant::now() < t)
    }

    /// One warn per outage (DS-179 per-target dedup style; storm rules).
    fn enter_outage(&mut self, e: &str) {
        if let Some(rc) = &mut self.reconnect {
            if !rc.outage {
                log_warn!(
                    "ds-antilight: control socket lost ({e}); reconnecting + retrying once, then backing off 2s..30s"
                );
                rc.outage = true;
            }
        }
    }

    /// Record a successful round-trip: reset backoff, clear the outage (one info).
    fn note_ok(&mut self) {
        if let Some(rc) = &mut self.reconnect {
            rc.last_ok = Some(Instant::now());
            rc.backoff = BACKOFF_MIN;
            rc.backoff_until = None;
            if rc.outage {
                log_info!("ds-antilight: control socket reconnected (hello+auth+resubscribe ok)");
                rc.outage = false;
            }
        }
    }

    /// After a failed reconnect+retry: back off (2 s doubling to 30 s); while the
    /// backoff window is active, calls return early WITHOUT logging (no warn storm).
    fn enter_backoff(&mut self, e: &str) {
        if let Some(rc) = &mut self.reconnect {
            rc.backoff = std::cmp::min(rc.backoff.saturating_mul(2), BACKOFF_MAX);
            rc.backoff_until = Some(Instant::now() + rc.backoff);
            log_debug!(
                "ds-antilight: reconnect retry failed ({e}); backing off {:?}",
                rc.backoff
            );
        }
    }

    /// DS-183/DS-194 watchdog: if the last successful control round-trip is older
    /// than [`WATCHDOG`], first prove the connection is still alive with ONE cheap
    /// liveness op (`get /meta`) through the normal client path. DS-194: while
    /// idle (every offer skip-unchanged) no round-trips happen, so staleness alone
    /// does NOT mean the connection is dead — on liveness success `note_ok`
    /// refreshes `last_ok` and NO reconnect (and no DS-192 cache clear) happens, so
    /// an idle helper no longer reconnects every WATCHDOG. Only when the liveness
    /// op fails do we proactively reconnect; a failed reconnect takes the existing
    /// outage -> backoff path. Cheap when fresh (no I/O).
    fn watchdog(&mut self) {
        if self.reconnect.is_none() || self.in_backoff() {
            return;
        }
        let stale = self
            .reconnect
            .as_ref()
            .and_then(|r| r.last_ok)
            .is_none_or(|t| t.elapsed() > WATCHDOG);
        if !stale {
            return;
        }
        // DS-194: one cheap liveness round-trip on the existing connection before
        // declaring it dead. Success => the connection is fine, just refresh
        // last_ok (no reconnect, no log, no cache clear).
        if self.client.get("/meta", None).is_ok() {
            self.note_ok();
            return;
        }
        if let Err(e) = self.do_reconnect() {
            self.enter_outage(&e);
            self.enter_backoff(&e);
        } else {
            self.note_ok();
        }
    }

    /// Run one control-plane op with DS-183 resilience: on an io-like error, close the
    /// connection, reconnect (hello+auth+resubscribe) and retry the op ONCE; if that
    /// fails too, back off (2 s doubling to 30 s) and report. Server-side errors are
    /// returned without a reconnect.
    fn control_call(
        &mut self,
        mut f: impl FnMut(&mut ds_client::Client) -> Result<Value, ds_client::ClientError>,
    ) -> Result<Value, String> {
        self.watchdog();
        if self.in_backoff() {
            return Err("control socket in backoff".into());
        }
        match f(&mut self.client) {
            Ok(v) => {
                self.note_ok();
                Ok(v)
            }
            Err(e) if is_io_like(&e) => {
                let msg = e.to_string();
                self.enter_outage(&msg);
                if self.reconnect.is_some() {
                    match self.do_reconnect() {
                        Ok(()) => match f(&mut self.client) {
                            Ok(v) => {
                                self.note_ok();
                                Ok(v)
                            }
                            Err(e2) => {
                                let m = e2.to_string();
                                self.enter_backoff(&m);
                                Err(format!("retry after reconnect failed: {m}"))
                            }
                        },
                        Err(re) => {
                            self.enter_backoff(&re);
                            Err(format!("reconnect failed: {re}"))
                        }
                    }
                } else {
                    Err(msg)
                }
            }
            Err(e) => Err(e.to_string()),
        }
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
        brightness_step: u8,
        brightness_min_delta: u8,
        brightness_hysteresis: u8,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(WriterInner {
                slot: None,
                last: HashMap::new(),
                client,
                reconnect: None,
                change_threshold,
                min_led_brightness,
                min_screen_brightness,
                backlight_paths,
                max_sets_per_frame,
                max_writes_per_sec: max_writes_per_sec.max(1) as usize,
                brightness_step: brightness_step.max(1),
                brightness_min_delta: brightness_min_delta.max(1),
                brightness_hysteresis,
                last_raw: HashMap::new(),
                write_times: VecDeque::new(),
                frames: 0,
                sets: 0,
                skipped: 0,
                dropped: 0,
            })),
        }
    }

    /// DS-183: give the writer the context needed to reconnect its control socket
    /// after a daemon restart: socket path + token file. Without this the writer
    /// keeps a dead client forever (the observed broken-pipe warn loop).
    pub fn set_reconnect_ctx(&self, socket: PathBuf, token_file: PathBuf) {
        let mut i = self.inner.lock().unwrap();
        i.reconnect = Some(ReconnectCtx {
            socket,
            token_file,
            subscriptions: Vec::new(),
            last_ok: Some(Instant::now()),
            backoff: BACKOFF_MIN,
            backoff_until: None,
            outage: false,
        });
    }

    /// DS-183: subscriptions to re-establish after every reconnect (the writer itself
    /// holds none today; the placement client owns `/devices` + `/deck/device/*` on
    /// its own connection and resubscribes in its watcher loop).
    pub fn resubscribe(&self, paths: &[String]) {
        let mut i = self.inner.lock().unwrap();
        if let Some(rc) = &mut i.reconnect {
            rc.subscriptions = paths.to_vec();
        }
    }

    /// Update tunables after a config reload (DS-165).
    #[allow(clippy::too_many_arguments)]
    pub fn update_params(
        &self,
        change_threshold: u8,
        min_led_brightness: u8,
        min_screen_brightness: u8,
        backlight_paths: Vec<String>,
        max_sets_per_frame: usize,
        max_writes_per_sec: u32,
        brightness_step: u8,
        brightness_min_delta: u8,
        brightness_hysteresis: u8,
    ) {
        let mut i = self.inner.lock().unwrap();
        i.change_threshold = change_threshold;
        i.min_led_brightness = min_led_brightness;
        i.min_screen_brightness = min_screen_brightness;
        i.backlight_paths = backlight_paths;
        i.max_sets_per_frame = max_sets_per_frame.max(1);
        i.max_writes_per_sec = max_writes_per_sec.max(1) as usize;
        i.brightness_step = brightness_step.max(1);
        i.brightness_min_delta = brightness_min_delta.max(1);
        i.brightness_hysteresis = brightness_hysteresis;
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
        // DS-183/DS-194 watchdog runs on every tick, even with an empty slot: a
        // control connection stale longer than WATCHDOG gets one liveness op and
        // is only proactively re-established when that op fails.
        inner.watchdog();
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
        for (path, mut value) in todo {
            // DS-187: numeric backlight paths (keys/dial brightness) are quantized
            // onto the brightness_step grid (rounded to nearest; the min-screen
            // floor is quantized too so the clamp cannot land off-grid) and only
            // written when the quantized value moved at least brightness_min_delta
            // from the last written value — capture noise of ±1-2 in the source
            // frames must not flicker the deck
            let mut raw_v: Option<u8> = None;
            if is_backlight_path(&path) {
                if let Some(v) = value.as_u64() {
                    let raw = v as u8;
                    raw_v = Some(raw);
                    let qmin = crate::color::quantize_brightness(
                        inner.min_screen_brightness,
                        inner.brightness_step,
                    )
                    .max(inner.min_screen_brightness);
                    let q_raw = crate::color::quantize_brightness(
                        raw.max(inner.min_screen_brightness),
                        inner.brightness_step,
                    )
                    .max(qmin);
                    // DS-190 hysteresis: while the raw value stays within
                    // brightness_hysteresis of the raw value that produced the last
                    // written bucket, keep that bucket — boundary oscillation
                    // (raw hovering at a step edge, e.g. 57/58 at the 55/60 edge)
                    // then produces zero writes
                    let q = match (inner.last.get(&path), inner.last_raw.get(&path)) {
                        (Some(prev), Some(r)) if prev.is_u64() => {
                            if (raw as i32 - i32::from(*r)).abs()
                                <= i32::from(inner.brightness_hysteresis)
                            {
                                prev.as_u64().unwrap() as u8
                            } else {
                                q_raw
                            }
                        }
                        _ => q_raw,
                    };
                    value = json!(q);
                }
            }
            // deck_backlight.changed: skip when every channel moved less than the
            // threshold; numeric backlight paths use the DS-187 min-delta compare
            let changed = match inner.last.get(&path) {
                Some(prev) if value.is_u64() && prev.is_u64() => {
                    prev.as_u64().unwrap().abs_diff(value.as_u64().unwrap())
                        >= u64::from(inner.brightness_min_delta)
                }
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
            if let Some(r) = raw_v {
                inner.last_raw.insert(path.clone(), r);
            }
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
        // one transaction per drained frame — DS-183: io errors reconnect
        // (hello+auth+resubscribe) and retry ONCE, then back off; the outage warn is
        // logged once per outage inside control_call (no journal spam on restart)
        let ops_json = json!(ops);
        let resp = match inner.control_call(|c| c.set(ops_json.clone(), None)) {
            Ok(r) => r,
            Err(e) => {
                if inner.reconnect.is_some() {
                    log_debug!("ds-ambilight: set failed (handled by reconnect/backoff): {e}");
                } else {
                    log_warn!("ds-ambilight: set failed: {e}");
                }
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

impl LedWriter {
    /// Test-only: (outage warn active, in backoff, backoff remaining).
    #[cfg(test)]
    pub(crate) fn reconnect_debug(&self) -> (bool, bool, Option<Duration>) {
        let i = self.inner.lock().unwrap();
        match &i.reconnect {
            Some(rc) => (
                rc.outage,
                i.in_backoff(),
                rc.backoff_until
                    .map(|t| t.saturating_duration_since(Instant::now())),
            ),
            None => (false, false, None),
        }
    }

    /// Test-only: make the watchdog consider the connection stale (last_ok = None).
    #[cfg(test)]
    pub(crate) fn force_stale(&self) {
        let mut i = self.inner.lock().unwrap();
        if let Some(rc) = &mut i.reconnect {
            rc.last_ok = None;
        }
    }

    /// Test-only: (entries in the skip-unchanged `last` map, entries in the DS-190
    /// `last_raw` hysteresis map).
    #[cfg(test)]
    pub(crate) fn tracked_debug(&self) -> (usize, usize) {
        let i = self.inner.lock().unwrap();
        (i.last.len(), i.last_raw.len())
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

    // ---- DS-183: control-socket auto-reconnect ---------------------------------

    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::atomic::{AtomicUsize, Ordering as AOrd};

    /// What the fake daemon recorded.
    #[derive(Default, Debug)]
    struct FakeStats {
        accepts: AtomicUsize,
        auths: AtomicUsize,
        subs: AtomicUsize,
        sets_ok: AtomicUsize,
        gets: AtomicUsize,
        /// set once the first drop (set or get, per `DropFirst`) was triggered
        dropped_first: AtomicUsize,
    }

    /// Which op the fake daemon drops on its FIRST occurrence — closing the
    /// connection without a reply, simulating a dead connection / daemon restart.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DropFirst {
        None,
        Set,
        Get,
    }

    /// A fake daemon control socket. `drop_first` closes the connection when the
    /// FIRST matching `set`/`get` arrives (no reply) — simulating a dead
    /// connection / daemon restart. Every later connection answers normally.
    struct FakeDaemon {
        sock: std::path::PathBuf,
        stats: Arc<FakeStats>,
        stop: Arc<AtomicUsize>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl FakeDaemon {
        fn start(dir: &std::path::Path, drop_first: DropFirst) -> Self {
            let sock = dir.join("daemon.sock");
            std::fs::write(
                dir.join("token"),
                "faketoken0123456789abcdef0123456789abcdef0123456789abcdef0123456789\n",
            )
            .unwrap();
            let listener = UnixListener::bind(&sock).unwrap();
            let stats = Arc::new(FakeStats::default());
            let stop = Arc::new(AtomicUsize::new(0));
            let (st2, dr) = (stats.clone(), drop_first);
            let stop2 = stop.clone();
            let handle = std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop2.load(AOrd::Acquire) == 1 {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    st2.accepts.fetch_add(1, AOrd::Relaxed);
                    let st = st2.clone();
                    // one handler thread per connection; the drop-once flag is atomic
                    // so exactly the FIRST matching op on the FIRST connection is dropped
                    std::thread::spawn(move || {
                        handle_conn(stream, st, dr);
                    });
                }
            });
            Self {
                sock,
                stats,
                stop,
                handle: Some(handle),
            }
        }

        fn client(&self) -> ds_client::Client {
            let mut c = ds_client::Client::connect(&self.sock).expect("connect");
            c.hello("ds-ambilight-test").expect("hello");
            c.authenticate_token_file(Some(&self.sock.parent().unwrap().join("token")))
                .expect("auth");
            c
        }
    }

    impl Drop for FakeDaemon {
        fn drop(&mut self) {
            self.stop.store(1, AOrd::Release);
            let _ = UnixStream::connect(&self.sock); // wake the accept loop
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn handle_conn(mut stream: UnixStream, st: Arc<FakeStats>, drop_first: DropFirst) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return; // peer gone
            }
            let Ok(req) = serde_json::from_str::<Value>(line.trim()) else {
                return;
            };
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let op = req.get("op").and_then(Value::as_str).unwrap_or("");
            let reply = |stream: &mut UnixStream, v: Value| {
                let _ = stream
                    .write_all(format!("{}\n", serde_json::to_string(&v).unwrap()).as_bytes());
                let _ = stream.flush();
            };
            match op {
                "hello" => reply(
                    &mut stream,
                    json!({"id": id, "ok": true, "result": {"op":"welcome","protocol":1,"rev":0,"server":"fake/1.0"}}),
                ),
                "auth" => {
                    st.auths.fetch_add(1, AOrd::Relaxed);
                    reply(
                        &mut stream,
                        json!({"id": id, "ok": true, "result": {"scope":"admin"}}),
                    );
                }
                "subscribe" => {
                    st.subs.fetch_add(1, AOrd::Relaxed);
                    reply(
                        &mut stream,
                        json!({"id": id, "ok": true, "result": {"id": 1, "subscribed": req.get("path").cloned().unwrap_or(Value::Null)}}),
                    );
                }
                "set" => {
                    if drop_first == DropFirst::Set && st.dropped_first.swap(1, AOrd::Relaxed) == 0
                    {
                        return; // close without replying: the daemon "restarted"
                    }
                    st.sets_ok.fetch_add(1, AOrd::Relaxed);
                    reply(&mut stream, json!({"id": id, "ok": true, "rev": 1}));
                }
                "get" => {
                    st.gets.fetch_add(1, AOrd::Relaxed);
                    if drop_first == DropFirst::Get && st.dropped_first.swap(1, AOrd::Relaxed) == 0
                    {
                        return; // DS-194: the watchdog liveness get hits a dead connection
                    }
                    reply(
                        &mut stream,
                        json!({"id": id, "ok": true, "result": {"path": "/x", "value": {}}}),
                    )
                }
                "ping" => reply(
                    &mut stream,
                    json!({"id": id, "ok": true, "result": {"pong": true}}),
                ),
                _ => reply(&mut stream, json!({"id": id, "ok": true, "result": {}})),
            }
        }
    }

    fn test_writer(client: ds_client::Client, sock: &std::path::Path) -> LedWriter {
        let w = LedWriter::new(client, 0, 4, 15, vec![], 8, 100, 5, 2, 2);
        w.set_reconnect_ctx(sock.to_path_buf(), sock.parent().unwrap().join("token"));
        w.resubscribe(&["/devices".to_string(), "/deck/device/*".to_string()]);
        w
    }

    fn plan(color: Rgb) -> FramePlan {
        FramePlan {
            leds: vec![("/controls/base/led".to_string(), color, 80)],
            backlights: vec![],
            screen_brightness: 50,
        }
    }

    #[test]
    fn ds183_reconnects_reauths_resubscribes_and_retries_once() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeDaemon::start(tmp.path(), DropFirst::Set); // drop the first set
        let w = test_writer(fake.client(), &fake.sock);

        // first drain: the set hits the dropped connection -> reconnect -> retry once
        w.offer(plan(Rgb(255, 0, 0)));
        let n = w
            .drain_once()
            .expect("drain must succeed after reconnect+retry");
        assert_eq!(n, 1, "the retried set must land");

        let accepts = fake.stats.accepts.load(AOrd::Relaxed);
        let auths = fake.stats.auths.load(AOrd::Relaxed);
        let subs = fake.stats.subs.load(AOrd::Relaxed);
        let sets = fake.stats.sets_ok.load(AOrd::Relaxed);
        assert_eq!(accepts, 2, "original conn + one reconnect, got {accepts}");
        assert_eq!(auths, 2, "re-authenticated on the new conn");
        assert_eq!(subs, 2, "both subscriptions re-established (2 paths)");
        assert_eq!(sets, 1, "the set succeeded exactly once (on the retry)");
        assert!(!w.reconnect_debug().0, "outage cleared after recovery");

        // steady state: a second, different write goes through on the healthy conn
        w.offer(plan(Rgb(0, 255, 0)));
        assert_eq!(w.drain_once().unwrap(), 1);
        assert_eq!(
            fake.stats.accepts.load(AOrd::Relaxed),
            2,
            "no extra reconnect"
        );
    }

    #[test]
    fn ds183_backs_off_when_the_daemon_stays_down() {
        let tmp = tempfile::tempdir().unwrap();
        // server that accepts and immediately closes every connection
        let sock = tmp.path().join("daemon.sock");
        std::fs::write(
            tmp.path().join("token"),
            "faketoken0123456789abcdef0123456789abcdef0123456789abcdef0123456789\n",
        )
        .unwrap();
        let listener = UnixListener::bind(&sock).unwrap();
        let stop = Arc::new(AtomicUsize::new(0));
        let stop2 = stop.clone();
        let h = std::thread::spawn(move || {
            for s in listener.incoming() {
                if stop2.load(AOrd::Acquire) == 1 {
                    break;
                }
                drop(s); // close instantly
            }
        });

        let w = test_writer(fake_client(&sock), &sock);
        w.offer(plan(Rgb(1, 2, 3)));
        let r1 = w.drain_once();
        assert!(r1.is_err(), "set must fail while the daemon is down");
        let (outage, in_backoff, remaining) = w.reconnect_debug();
        assert!(outage, "one outage warn active");
        assert!(in_backoff, "backoff engaged after the failed retry");
        assert!(remaining.is_some_and(|d| d <= BACKOFF_MAX && d > Duration::ZERO));
        // while backing off, further drains fail fast without touching the socket
        w.offer(plan(Rgb(4, 5, 6)));
        assert!(w.drain_once().is_err());
        stop.store(1, AOrd::Release);
        let _ = UnixStream::connect(&sock);
        let _ = h.join();
    }

    fn fake_client(sock: &std::path::Path) -> ds_client::Client {
        // the server drops us on hello, so build the client struct via a real
        // connect and ignore the handshake result — the writer only needs the
        // (doomed) connection object to start from
        match ds_client::Client::connect(sock) {
            Ok(mut c) => {
                let _ = c.hello("ds-ambilight-test");
                let _ = c.authenticate_token_file(Some(&sock.parent().unwrap().join("token")));
                c
            }
            Err(e) => panic!("connect: {e}"),
        }
    }

    #[test]
    fn ds183_watchdog_proactively_reconnects_a_stale_dead_connection() {
        let tmp = tempfile::tempdir().unwrap();
        // the FIRST `get` (the DS-194 liveness op) is dropped without a reply:
        // the connection is really dead, so the watchdog must still reconnect
        let fake = FakeDaemon::start(tmp.path(), DropFirst::Get);
        let w = test_writer(fake.client(), &fake.sock);
        assert_eq!(fake.stats.accepts.load(AOrd::Relaxed), 1);

        w.force_stale(); // last ok round-trip "older than 30 s"
        assert_eq!(w.drain_once().unwrap(), 0, "empty slot: nothing to write");
        assert_eq!(
            fake.stats.gets.load(AOrd::Relaxed),
            1,
            "one liveness get ran"
        );
        assert_eq!(
            fake.stats.accepts.load(AOrd::Relaxed),
            2,
            "watchdog proactively reconnected after the liveness op failed"
        );
        assert_eq!(fake.stats.auths.load(AOrd::Relaxed), 2, "re-authed");
        assert_eq!(fake.stats.subs.load(AOrd::Relaxed), 2, "resubscribed");
    }

    // ---- DS-194: a stale-but-HEALTHY connection must NOT reconnect-loop ----

    #[test]
    fn ds194_watchdog_stale_but_healthy_runs_liveness_get_without_reconnect() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeDaemon::start(tmp.path(), DropFirst::None); // healthy server
        let w = test_writer(fake.client(), &fake.sock);

        // steady state: first write lands, the unchanged offer is skipped
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(w.drain_once().unwrap(), 1);
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(w.drain_once().unwrap(), 0, "unchanged, healthy -> skip");
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 1);
        assert_eq!(w.tracked_debug(), (1, 0));

        // idle + stale (the 30 s watchdog window elapsed with no round-trips):
        // the watchdog must run ONE liveness get /meta and NOT reconnect
        w.force_stale();
        assert_eq!(w.drain_once().unwrap(), 0, "empty slot: nothing to write");
        assert_eq!(
            fake.stats.gets.load(AOrd::Relaxed),
            1,
            "one liveness get ran"
        );
        assert_eq!(
            fake.stats.accepts.load(AOrd::Relaxed),
            1,
            "NO reconnect on a healthy-but-stale connection (DS-194)"
        );
        assert_eq!(fake.stats.auths.load(AOrd::Relaxed), 1, "no re-auth");
        assert_eq!(
            w.tracked_debug(),
            (1, 0),
            "no DS-192 cache clear without a real reconnect"
        );

        // last_ok was refreshed by note_ok: the next drain runs no liveness op
        assert_eq!(w.drain_once().unwrap(), 0);
        assert_eq!(
            fake.stats.gets.load(AOrd::Relaxed),
            1,
            "last_ok refreshed: no second liveness op"
        );

        // and an unchanged offer is still skipped — no resend, no reconnect loop
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(w.drain_once().unwrap(), 0);
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 1);
        assert_eq!(fake.stats.accepts.load(AOrd::Relaxed), 1);
    }

    #[test]
    fn ds194_watchdog_stale_dead_socket_takes_outage_backoff_path() {
        // server accepts and immediately closes every connection (daemon "down"):
        // the liveness get fails AND the reconnect fails -> outage + backoff
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("daemon.sock");
        std::fs::write(
            tmp.path().join("token"),
            "faketoken0123456789abcdef0123456789abcdef0123456789abcdef0123456789\n",
        )
        .unwrap();
        let listener = UnixListener::bind(&sock).unwrap();
        let stop = Arc::new(AtomicUsize::new(0));
        let stop2 = stop.clone();
        let h = std::thread::spawn(move || {
            for s in listener.incoming() {
                if stop2.load(AOrd::Acquire) == 1 {
                    break;
                }
                drop(s); // close instantly
            }
        });

        let w = test_writer(fake_client(&sock), &sock);
        w.force_stale();
        w.offer(plan(Rgb(1, 2, 3)));
        assert!(w.drain_once().is_err(), "drain must fail while down");
        let (outage, in_backoff, remaining) = w.reconnect_debug();
        assert!(outage, "one outage warn active");
        assert!(in_backoff, "backoff engaged after the failed reconnect");
        assert!(remaining.is_some_and(|d| d <= BACKOFF_MAX && d > Duration::ZERO));
        stop.store(1, AOrd::Release);
        let _ = UnixStream::connect(&sock);
        let _ = h.join();
    }

    // ---- DS-192: a control reconnect must invalidate the skip-unchanged cache ---

    #[test]
    fn ds192_unchanged_offer_is_resent_once_after_watchdog_reconnect() {
        let tmp = tempfile::tempdir().unwrap();
        // the first `get` (the DS-194 watchdog liveness op) is dropped: a REAL
        // outage, so the watchdog reconnects and clears the cache
        let fake = FakeDaemon::start(tmp.path(), DropFirst::Get);
        let w = test_writer(fake.client(), &fake.sock);

        // steady state: first write lands, the unchanged offer is skipped (b)
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(w.drain_once().unwrap(), 1);
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(
            w.drain_once().unwrap(),
            0,
            "unchanged, no reconnect -> skip"
        );
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 1);
        assert_eq!(w.tracked_debug(), (1, 0));

        // simulated outage: the watchdog reconnects on the next drain and clears
        // the cache, so the SAME offer is re-written (a)
        w.force_stale();
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(
            w.drain_once().unwrap(),
            1,
            "after reconnect the unchanged offer must be re-sent"
        );
        assert_eq!(
            fake.stats.accepts.load(AOrd::Relaxed),
            2,
            "watchdog reconnected"
        );
        assert_eq!(
            fake.stats.sets_ok.load(AOrd::Relaxed),
            2,
            "value re-written"
        );
        assert_eq!(
            w.tracked_debug(),
            (1, 0),
            "cache re-populated by the resend"
        );

        // the resend happened exactly ONCE: steady-state skip resumes
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(w.drain_once().unwrap(), 0);
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 2);
        assert_eq!(
            fake.stats.accepts.load(AOrd::Relaxed),
            2,
            "no extra reconnect"
        );
    }

    #[test]
    fn ds192_unchanged_offer_is_resent_after_outage_reconnect_mid_drain() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeDaemon::start(tmp.path(), DropFirst::Set); // first set dropped: outage
        let w = test_writer(fake.client(), &fake.sock);

        // the first drain hits the dead connection, reconnects inside
        // do_reconnect (cache cleared there) and retries the set once
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(w.drain_once().unwrap(), 1);
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 1);
        assert_eq!(fake.stats.accepts.load(AOrd::Relaxed), 2);

        // the daemon "restarted" (its /controls state is empty): the next identical
        // offer must NOT be skipped — it has to be re-sent
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(
            w.drain_once().unwrap(),
            1,
            "unchanged offer after an outage reconnect must be re-written"
        );
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 2);
        // exactly once: the following identical offer is skipped again
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(w.drain_once().unwrap(), 0);
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 2);
    }

    #[test]
    fn ds192_reconnect_clears_last_raw_so_hysteresis_rearms() {
        let tmp = tempfile::tempdir().unwrap();
        // DS-194: the liveness get is dropped (real outage) so the watchdog
        // actually reconnects and clears last/last_raw
        let fake = FakeDaemon::start(tmp.path(), DropFirst::Get);
        let w = test_writer(fake.client(), &fake.sock);
        let bri_plan = |b: u8| FramePlan {
            leds: vec![],
            backlights: vec![("/controls/dial/brightness".to_string(), b)],
            screen_brightness: 50,
        };
        // first write: raw 57 -> bucket 55, last_raw = 57 (c: both maps tracked)
        w.offer(bri_plan(57));
        assert_eq!(w.drain_once().unwrap(), 1);
        assert_eq!(w.tracked_debug(), (1, 1));

        // simulated outage + watchdog reconnect: last AND last_raw are cleared
        w.force_stale();
        assert_eq!(w.drain_once().unwrap(), 0, "empty slot: nothing to write");
        assert_eq!(fake.stats.accepts.load(AOrd::Relaxed), 2, "reconnected");
        assert_eq!(
            w.tracked_debug(),
            (0, 0),
            "last_raw cleared together with last"
        );

        // hysteresis re-armed: the same raw value is re-written once (not skipped),
        // then 57/58 oscillation stays inside the margin -> zero writes again
        w.offer(bri_plan(57));
        assert_eq!(w.drain_once().unwrap(), 1, "re-sent after reconnect");
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 2);
        for i in 0..10u8 {
            w.offer(bri_plan(if i % 2 == 0 { 57 } else { 58 }));
            assert_eq!(w.drain_once().unwrap(), 0, "hysteresis tick {i}");
        }
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 2);
    }

    /// Full DS-183 scenario on a private stack: boot a private ds-vdev + a real
    /// ds-daemon child, write through the writer, KILL the daemon (restart scenario),
    /// boot a new daemon on the same data dir, and assert the next drain reconnects
    /// and succeeds — no process restart of the helper.
    #[test]
    fn ds183_survives_a_real_daemon_restart_on_private_vdev() {
        use std::process::{Command, Stdio};
        let tmp = tempfile::tempdir().unwrap();
        let vdev_sock = tmp.path().join("vdev.sock");
        let _vdev =
            ds_vdev::VdevServer::start(&vdev_sock, ds_vdev::HubConfig::default()).expect("vdev");
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let bin = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug/ds-daemon")
            .canonicalize()
            .expect("target/debug/ds-daemon must exist (cargo build -p ds-daemon)");

        fn spawn_daemon(bin: &Path, data: &Path, dev: &str) -> std::process::Child {
            Command::new(bin)
                .args([
                    "run",
                    "--device",
                    dev,
                    "--data-dir",
                    &data.display().to_string(),
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn ds-daemon")
        }

        fn wait_ready(data: &Path, secs: u64) {
            let sock = data.join("daemon.sock");
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(secs) {
                if sock.exists() {
                    if let Ok(mut c) = ds_client::Client::connect(&sock) {
                        if c.hello("t").is_ok()
                            && c.authenticate_token_file(Some(&data.join("token"))).is_ok()
                            && c.ping().is_ok()
                        {
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("daemon did not become ready");
        }

        let dev = format!("virtual:{}", vdev_sock.display());
        let mut daemon = spawn_daemon(&bin, &data, &dev);
        wait_ready(&data, 20);

        let sock = data.join("daemon.sock");
        let token = data.join("token");
        let client = {
            let mut c = ds_client::Client::connect(&sock).unwrap();
            c.hello("ds-antilight-itest").unwrap();
            c.authenticate_token_file(Some(&token)).unwrap();
            c
        };
        let w = LedWriter::new(client, 0, 4, 15, vec![], 8, 100, 5, 2, 2);
        w.set_reconnect_ctx(sock.clone(), token.clone());

        // 1) healthy write lands
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(w.drain_once().unwrap(), 1);
        let mut check = ds_client::Client::connect(&sock).unwrap();
        check.hello("t").unwrap();
        check.authenticate_token_file(Some(&token)).unwrap();
        let v = check
            .get("/controls/base/led", None)
            .unwrap()
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap();
        assert_eq!(v["color"], "#ff0000", "red landed before the restart: {v}");

        // 2) daemon restart (the DS-183 scenario): kill + respawn on the same data dir
        let _ = daemon.kill();
        let _ = daemon.wait();
        let mut daemon2 = spawn_daemon(&bin, &data, &dev);
        wait_ready(&data, 20);

        // 3) the helper's next drain must reconnect and succeed without any restart
        w.offer(plan(Rgb(0, 0, 255)));
        let n = w
            .drain_once()
            .expect("drain after daemon restart must reconnect+retry");
        assert_eq!(n, 1);

        let mut check2 = ds_client::Client::connect(&sock).unwrap();
        check2.hello("t").unwrap();
        check2.authenticate_token_file(Some(&token)).unwrap();
        let v2 = check2
            .get("/controls/base/led", None)
            .unwrap()
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap();
        assert_eq!(
            v2["color"], "#0000ff",
            "blue landed after the restart: {v2}"
        );

        let _ = daemon2.kill();
        let _ = daemon2.wait();
    }

    /// DS-192 on a private stack: boot a private ds-vdev + a real ds-daemon, write
    /// an LED value, KILL the daemon (its /controls state is rebuilt empty on
    /// restart, so the LED path vanishes), boot a fresh daemon on the same data
    /// dir, then offer the SAME unchanged plan: the watchdog reconnect must clear
    /// the skip-unchanged cache and the LED path must be written again. Without
    /// the DS-192 fix the unchanged offer is skipped and the device keeps its
    /// default rainbow animation.
    #[test]
    fn ds192_led_path_is_rewritten_after_daemon_restart_on_private_vdev() {
        use std::process::{Command, Stdio};
        let tmp = tempfile::tempdir().unwrap();
        let vdev_sock = tmp.path().join("vdev.sock");
        let _vdev =
            ds_vdev::VdevServer::start(&vdev_sock, ds_vdev::HubConfig::default()).expect("vdev");
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let bin = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug/ds-daemon")
            .canonicalize()
            .expect("target/debug/ds-daemon must exist (cargo build -p ds-daemon)");

        fn spawn_daemon(bin: &Path, data: &Path, dev: &str) -> std::process::Child {
            Command::new(bin)
                .args([
                    "run",
                    "--device",
                    dev,
                    "--data-dir",
                    &data.display().to_string(),
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn ds-daemon")
        }

        fn wait_ready(data: &Path, secs: u64) {
            let sock = data.join("daemon.sock");
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(secs) {
                if sock.exists() {
                    if let Ok(mut c) = ds_client::Client::connect(&sock) {
                        if c.hello("t").is_ok()
                            && c.authenticate_token_file(Some(&data.join("token"))).is_ok()
                            && c.ping().is_ok()
                        {
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("daemon did not become ready");
        }

        let dev = format!("virtual:{}", vdev_sock.display());
        let mut daemon = spawn_daemon(&bin, &data, &dev);
        wait_ready(&data, 20);

        let sock = data.join("daemon.sock");
        let token = data.join("token");
        let client = {
            let mut c = ds_client::Client::connect(&sock).unwrap();
            c.hello("ds-antilight-itest").unwrap();
            c.authenticate_token_file(Some(&token)).unwrap();
            c
        };
        let w = LedWriter::new(client, 0, 4, 15, vec![], 8, 100, 5, 2, 2);
        w.set_reconnect_ctx(sock.clone(), token.clone());

        // 1) healthy write lands; while the daemon stays up an unchanged offer is
        //    skipped (the DS-192 bug is that this skip also applied after a restart)
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(w.drain_once().unwrap(), 1);
        w.offer(plan(Rgb(255, 0, 0)));
        assert_eq!(w.drain_once().unwrap(), 0, "skipped while daemon is up");

        // 2) daemon restart: kill + respawn on the same data dir (state is empty)
        let _ = daemon.kill();
        let _ = daemon.wait();
        let mut daemon2 = spawn_daemon(&bin, &data, &dev);
        wait_ready(&data, 20);

        // 3) simulated stale connection (the watchdog would fire after 30 s in
        //    production): reconnect clears the cache, the SAME offer is re-written
        w.force_stale();
        w.offer(plan(Rgb(255, 0, 0)));
        let n = w
            .drain_once()
            .expect("drain after daemon restart must reconnect and re-send");
        assert_eq!(
            n, 1,
            "unchanged LED value must be re-written after reconnect"
        );

        // 4) the LED path is really set again on the fresh daemon
        let mut check = ds_client::Client::connect(&sock).unwrap();
        check.hello("t").unwrap();
        check.authenticate_token_file(Some(&token)).unwrap();
        let v = check
            .get("/controls/base/led", None)
            .unwrap()
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null);
        assert_eq!(v["color"], "#ff0000", "LED path re-written: {v}");

        let _ = daemon2.kill();
        let _ = daemon2.wait();
    }
    #[test]
    fn ds187_brightness_noise_writes_nothing_after_the_first() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeDaemon::start(tmp.path(), DropFirst::None);
        let w = test_writer(fake.client(), &fake.sock);
        let bri_plan = |b: u8| FramePlan {
            leds: vec![],
            backlights: vec![("/controls/dial/brightness".to_string(), b)],
            screen_brightness: 50,
        };
        // first write lands (56 quantizes to 55 with the default step 5)
        w.offer(bri_plan(56));
        assert_eq!(w.drain_once().unwrap(), 1);
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 1);
        // 50 noisy ticks: 55..57 all quantize to 55, delta 0 < min_delta 2 -> no writes
        for i in 0..50u8 {
            w.offer(bri_plan(55 + i % 3));
            assert_eq!(
                w.drain_once().unwrap(),
                0,
                "tick {i}: jitter must not write"
            );
        }
        assert_eq!(
            fake.stats.sets_ok.load(AOrd::Relaxed),
            1,
            "no jitter writes after the first"
        );
        // a real change (82 -> quantized 80, delta 25 >= 2) writes exactly once
        w.offer(bri_plan(82));
        assert_eq!(w.drain_once().unwrap(), 1);
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 2);
        // and stays quiet afterwards (81 -> 80 == last)
        for _ in 0..10 {
            w.offer(bri_plan(81));
            assert_eq!(w.drain_once().unwrap(), 0);
        }
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 2);
    }
    #[test]
    fn ds190_hysteresis_kills_boundary_oscillation() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeDaemon::start(tmp.path(), DropFirst::None);
        // step 5, min_delta 2, hysteresis 2 (test_writer defaults)
        let w = test_writer(fake.client(), &fake.sock);
        let bri_plan = |b: u8| FramePlan {
            leds: vec![],
            backlights: vec![("/controls/dial/brightness".to_string(), b)],
            screen_brightness: 50,
        };
        // first write: raw 57 -> quantize round-nearest step 5 -> 55
        w.offer(bri_plan(57));
        assert_eq!(w.drain_once().unwrap(), 1);
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 1);
        // boundary oscillation 57/58 (quantize would flip 55<->60): hysteresis
        // keeps bucket 55 because |raw - last_raw| <= 2 -> ZERO writes
        for i in 0..50u8 {
            w.offer(bri_plan(if i % 2 == 0 { 57 } else { 58 }));
            assert_eq!(
                w.drain_once().unwrap(),
                0,
                "oscillation tick {i} must not write"
            );
        }
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 1);
        // margin respected: raw 60 is 3 away from last_raw 57 (> hysteresis 2)
        // -> re-quantize -> 60, delta 5 >= min_delta 2 -> exactly one write
        w.offer(bri_plan(60));
        assert_eq!(w.drain_once().unwrap(), 1);
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 2);
        // a real move 60 -> 40 writes once (delta 20)
        w.offer(bri_plan(40));
        assert_eq!(w.drain_once().unwrap(), 1);
        // and 41 stays sticky to 40
        w.offer(bri_plan(41));
        assert_eq!(w.drain_once().unwrap(), 0);
        assert_eq!(fake.stats.sets_ok.load(AOrd::Relaxed), 3);
    }
}
