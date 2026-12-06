//! The pipeline: per tick, re-resolve placement-aware selectors when the placement
//! map changed (DS-159), sample each frame target once, extract per-region colours
//! (average / dominant / band), smooth them (EMA + jump-snap), derive brightness, map
//! colours onto the resolved control paths (palette-aware), and offer one
//! [`FramePlan`] to the [`LedWriter`] (latest-wins). The writer's own drain task turns
//! offers into `set` transactions on the daemon socket.

use crate::color::{band_brightness, screen_brightness, Frame, Rgb, Smoother};
use crate::config::{
    is_backlight_path, is_led_path, Brightness, Config, Region, RegionMode, SourceKind,
};
use crate::placement::{PlacementClient, PlacementMap};
use crate::selector::{assign_colors, resolve, Target};
use crate::source::{Camera, ScreenFrames, ScreenSource};
use crate::watch::ConfigWatch;
use crate::writer::{FramePlan, LedWriter};
use crate::{log_debug, log_info, log_warn};
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// One frame source, either kind.
enum Source {
    Frames(ScreenFrames),
    Camera(Camera),
    /// DS-184: the monitor's bottom stripe (screen capture subprocess).
    Screen(Box<ScreenSource>),
}

/// The running ambilight pipeline.
/// Per-key change-only error logging (DS-179): the old single-slot dedup was
/// defeated when two targets (keys, dial) alternated failures, spamming one
/// warn per target per tick. This set warns once on transition INTO an error
/// state and logs once at info on RECOVERY.
#[derive(Default)]
struct ErrorDedup {
    active: std::collections::HashSet<String>,
}

/// What a `note` call observed.
enum Transition {
    Enter,
    Recover,
}

impl ErrorDedup {
    fn note(&mut self, key: &str, failed: bool) -> Option<Transition> {
        if failed {
            if self.active.insert(key.to_string()) {
                Some(Transition::Enter)
            } else {
                None
            }
        } else if self.active.remove(key) {
            Some(Transition::Recover)
        } else {
            None
        }
    }
}

/// DS-181: map a rect in FACING (grid/screen) coords into the RAW module-local
/// frame coords. `rot` is the source module's placement rot (CCW-positive, the
/// same convention as `selector::local_cell`): facing = R_rot(local), so
/// raw = R_-rot(facing). Normalized [fx, fy, fw, fh], y down.
pub fn rotate_rect_facing_to_raw(rect: [f64; 4], rot: u32) -> [f64; 4] {
    let [fx, fy, fw, fh] = rect;
    match rot % 360 {
        90 => [fy, 1.0 - fx - fw, fh, fw],
        180 => [1.0 - fx - fw, 1.0 - fy - fh, fw, fh],
        270 => [1.0 - fy - fh, fx, fh, fw],
        _ => rect,
    }
}

/// DS-181: the raw-frame rects of the N facing-x bands, i.e. facing band i of N is
/// `[i/N, 0, 1/N, 1]` in facing coords, mapped into raw frame coords by the source
/// module's rot. Band 0 is facing-left (deck-left = screen-left, since the grid col
/// encodes facing x in both orientations — the daemon transposes the grid when the
/// base is vertical).
pub fn facing_band_rects(n: usize, rot: u32) -> Vec<[f64; 4]> {
    let n = n.max(1);
    (0..n)
        .map(|i| {
            let fx = i as f64 / n as f64;
            rotate_rect_facing_to_raw([fx, 0.0, 1.0 / n as f64, 1.0], rot)
        })
        .collect()
}

/// The placement rot of the module that owns source frame `frame`
/// (`keys`/`key:N` -> the keys module, `dial` -> the dial module). 0 when unknown.
pub fn frame_module_rot(map: &crate::placement::PlacementMap, frame: &str) -> u32 {
    // DS-184: only module frames (keys panel, dial) have a placement rot; the
    // screen stripe and the camera are facing-oriented already (rot 0)
    let kind = match frame {
        "dial" => "dial",
        f if f == "keys" || f.starts_with("key:") => "keys", // both come from the keys panel
        _ => return 0,
    };
    map.devices
        .values()
        .find(|d| d.kind == kind && d.connection == "connected" && d.placement.is_some())
        .and_then(|d| d.placement.as_ref())
        .map(|p| p.rot)
        .unwrap_or(0)
}

/// Build the `/preview/ws` screen-frames source (explicit port, else resolve
/// `<socket-dir>/http.port` and re-read it on every reconnect, DS-179).
fn frames_source(cfg: &Config, socket: &Path, token_file: &Path) -> Result<Source, String> {
    let token =
        std::fs::read_to_string(token_file).map_err(|e| format!("cannot read token file: {e}"))?;
    Ok(match cfg.preview_port {
        // explicit port: static
        Some(port) => Source::Frames(ScreenFrames::new(port, token.trim().to_string(), None)),
        // DS-179: no explicit port -> resolve <socket-dir>/http.port now and re-read
        // it on every reconnect (the daemon republishes it on restart)
        None => {
            let pf = socket
                .parent()
                .map(|d| d.join("http.port"))
                .ok_or("preview_port not set and socket has no directory")?;
            let port = crate::source::resolve_port_file(&pf)
                .ok_or("preview_port not set and <socket-dir>/http.port missing/unreadable")?;
            Source::Frames(ScreenFrames::new(port, token.trim().to_string(), Some(pf)))
        }
    })
}

pub struct Pipeline {
    cfg: Config,
    source: Source,
    writer: LedWriter,
    /// One smoother per assignment (band vector).
    smoothers: Vec<Smoother>,
    /// Frames sampled this tick, per target.
    frames: HashMap<String, Frame>,
    /// Live placement client (watcher + pooler threads).
    placement: PlacementClient,
    /// Placement version the current `resolved` was computed from.
    placement_version: u64,
    /// Resolved control paths per assignment (`None` = unresolved: no writes).
    resolved: Vec<Option<Vec<Target>>>,
    /// Signature of the resolved set at last log time: per assignment
    /// (resolved paths, source-frame module rot). Change-only logging (DS-165)
    /// and writer invalidation (DS-181: a rot change remaps the bands even when
    /// the paths are unchanged).
    last_resolved_sig: Vec<(Option<Vec<String>>, u32)>,
    /// How many times selectors were re-resolved (tests: burst → exactly 1).
    pub resolve_count: u64,
    /// Active error keys (change-only logging, DS-179 per-target dedup).
    errors: ErrorDedup,
    /// Ticks completed (stats/logs).
    pub ticks: u64,
    /// Last error (kept, not fatal — the python loop logs and continues).
    pub last_error: Option<String>,
}

impl Pipeline {
    /// Build a pipeline: connect + authenticate the control-plane client, prepare the
    /// source (preview WS for screen-frames; ffmpeg is spawned lazily on first sample),
    /// start the placement client and resolve all selectors once.
    pub fn new(cfg: Config, socket: &Path, token_file: &Path) -> Result<Self, String> {
        cfg.validate()?;
        let mut client = ds_client::Client::connect(socket).map_err(|e| e.to_string())?;
        client
            .hello("ds-ambilight/0.1.0")
            .map_err(|e| e.to_string())?;
        client
            .authenticate_token_file(Some(token_file))
            .map_err(|e| e.to_string())?;
        let writer = LedWriter::new(
            client,
            cfg.change_threshold,
            cfg.min_led_brightness,
            cfg.min_screen_brightness,
            cfg.screen_backlight_paths.clone(),
            cfg.max_sets_per_frame,
            cfg.max_writes_per_sec,
            cfg.brightness_step,
            cfg.brightness_min_delta,
            cfg.brightness_hysteresis,
        );
        let source = match cfg.source {
            SourceKind::ScreenFrames => frames_source(&cfg, socket, token_file)?,
            // DS-184: monitor bottom stripe; if no capture backend/geometry is
            // available, warn once and fall back to the keys panel frames
            SourceKind::Screen => match ScreenSource::start(&cfg.screen) {
                Ok(s) => Source::Screen(Box::new(s)),
                Err(e) => {
                    log_warn!(
                        "ds-antilight: screen source unavailable ({e}); falling back to keys panel frames"
                    );
                    frames_source(&cfg, socket, token_file)?
                }
            },
            SourceKind::Camera => Source::Camera(Camera::new(cfg.camera.clone())),
        };
        let smoothers = cfg
            .assignments
            .iter()
            .map(|_| Smoother::new(cfg.smoothing_alpha, cfg.jump_threshold))
            .collect();
        let placement = PlacementClient::start(socket, token_file)?;
        let (version, map) = placement.current();
        let mut p = Self {
            cfg,
            source,
            writer,
            smoothers,
            frames: HashMap::new(),
            placement,
            placement_version: version,
            resolved: Vec::new(),
            last_resolved_sig: Vec::new(),
            resolve_count: 0,
            errors: ErrorDedup::default(),
            ticks: 0,
            last_error: None,
        };
        p.resolve_all(&map);
        Ok(p)
    }

    /// Reload the config at runtime (DS-165 config watch): validate, swap, rebuild
    /// smoothers, re-resolve selectors against the current placement, update the
    /// writer's tunables (incl. the write cap).
    pub fn reload_config(&mut self, cfg: Config) -> Result<(), String> {
        cfg.validate()?;
        self.smoothers = cfg
            .assignments
            .iter()
            .map(|_| Smoother::new(cfg.smoothing_alpha, cfg.jump_threshold))
            .collect();
        self.writer.update_params(
            cfg.change_threshold,
            cfg.min_led_brightness,
            cfg.min_screen_brightness,
            cfg.screen_backlight_paths.clone(),
            cfg.max_sets_per_frame,
            cfg.max_writes_per_sec,
            cfg.brightness_step,
            cfg.brightness_min_delta,
            cfg.brightness_hysteresis,
        );
        self.cfg = cfg;
        let (_, map) = self.placement.current();
        self.resolve_all(&map);
        self.writer.invalidate(); // config changed: force rewrites
        Ok(())
    }

    /// The writer handle (to spawn the drain loop or drain manually in tests).
    pub fn writer(&self) -> LedWriter {
        self.writer.clone()
    }

    /// The live placement map (latest pooled resync).
    pub fn placement_map(&self) -> PlacementMap {
        self.placement.map()
    }

    /// Placement version the current resolution was computed from.
    pub fn placement_version(&self) -> u64 {
        self.placement.version()
    }

    /// Resolved targets per assignment (`None` = unresolved — no writes for it).
    pub fn resolved(&self) -> &[Option<Vec<Target>>] {
        &self.resolved
    }

    /// Resolved control paths per assignment (test/log view).
    pub fn resolved_paths(&self) -> Vec<Option<Vec<String>>> {
        self.resolved
            .iter()
            .map(|r| {
                r.as_ref()
                    .map(|ts| ts.iter().map(|t| t.path.clone()).collect())
            })
            .collect()
    }

    /// Re-resolve every selector against `map`; concrete-path assignments pass through.
    /// DS-165 change-only logging: info only when an assignment's resolved target set
    /// actually changed; one debug line per re-resolution pass.
    /// Returns true when the resolved target set actually changed (DS-165: callers
    /// invalidate/rewrite only then, so a version bump without a change is free).
    fn resolve_all(&mut self, map: &PlacementMap) -> bool {
        self.resolve_count += 1;
        let new: Vec<Option<Vec<Target>>> = self
            .cfg
            .assignments
            .iter()
            .map(|r| resolve_assignment(r, map))
            .collect();
        let sig: Vec<(Option<Vec<String>>, u32)> = new
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let paths = r
                    .as_ref()
                    .map(|ts| ts.iter().map(|t| t.path.clone()).collect());
                let rot = frame_module_rot(map, &Self::source_of(&self.cfg.assignments[i]).0);
                (paths, rot)
            })
            .collect();
        for (i, (old, new_s)) in self.last_resolved_sig.iter().zip(sig.iter()).enumerate() {
            if old != new_s {
                match &new_s.0 {
                    Some(paths) => log_info!(
                        "ds-ambilight: assignment {i} re-resolved -> {} target path(s) (placement v{})",
                        paths.len(),
                        self.placement_version
                    ),
                    None => log_info!(
                        "ds-ambilight: assignment {i} selector now UNRESOLVED (placement v{})",
                        self.placement_version
                    ),
                }
            }
        }
        log_debug!(
            "ds-antilight: placement v{}: re-resolved {} assignment(s)",
            self.placement_version,
            new.len()
        );
        let changed = self.last_resolved_sig != sig;
        self.last_resolved_sig = sig;
        self.resolved = new;
        changed
    }

    /// Effective source region of an assignment (the selector's `source_region`
    /// overrides the assignment-level frame/rect/mode/columns/brightness).
    fn source_of(r: &Region) -> (String, [f64; 4], RegionMode, usize, Brightness) {
        match &r.selector {
            Some(sel) if sel.source_region.is_some() => {
                let sr = sel.source_region.as_ref().unwrap();
                (
                    sr.frame.clone(),
                    sr.rect,
                    sr.mode,
                    sr.columns,
                    sr.brightness,
                )
            }
            _ => (r.frame.clone(), r.rect, r.mode, r.columns, r.brightness),
        }
    }

    async fn sample_target(&mut self, target: &str) -> Option<Frame> {
        match &mut self.source {
            // DS-184: the "screen" frame is not a daemon frame target; when the
            // source fell back to panel frames, map screen -> keys panel
            Source::Frames(s) => {
                let t = if target == "screen" { "keys" } else { target };
                s.sample(t).await
            }
            Source::Screen(s) => s.sample().await,
            Source::Camera(c) => c.sample().await,
        }
    }

    /// One pipeline tick: re-resolve selectors if the placement changed, sample every
    /// distinct frame target, compute region colours, smooth, offer to the writer.
    /// Returns the offered plan (for tests/logs).
    pub async fn tick_once(&mut self) -> Result<FramePlan, String> {
        // DS-159: placement events (pooled upstream) → re-resolve + force rewrites
        let (version, map) = self.placement.current();
        if version != self.placement_version {
            // DS-165: re-resolve on a new placement version, but only force the
            // writer to re-send when the resolved targets actually changed
            if self.resolve_all(&map) {
                self.writer.invalidate();
            }
            self.placement_version = version;
        }
        self.frames.clear();
        let targets: Vec<String> = self
            .cfg
            .assignments
            .iter()
            .map(|r| Self::source_of(r).0)
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        for t in targets {
            let key = format!("frame {t}");
            match self.sample_target(&t).await {
                Some(f) => {
                    // DS-179: one info line on recovery, not per tick
                    if matches!(self.errors.note(&key, false), Some(Transition::Recover)) {
                        log_info!("ds-antilight: frame back for target {t}");
                    }
                    self.frames.insert(t, f);
                }
                None => {
                    let e = format!("no frame for target {t}");
                    if matches!(self.errors.note(&key, true), Some(Transition::Enter)) {
                        log_warn!("ds-antilight: {e}");
                    }
                    self.last_error = Some(e);
                }
            }
        }
        let mut leds: Vec<(String, Rgb, u8)> = Vec::new();
        let mut backlights: Vec<(String, u8)> = Vec::new();
        let mut primary_bri: Option<u8> = None;
        for (i, region) in self.cfg.assignments.iter().enumerate() {
            let (frame, rect, mode, columns, brightness) = Self::source_of(region);
            let Some(f) = self.frames.get(&frame) else {
                continue;
            };
            // resolve targets for this assignment (concrete paths or live selector)
            let Some(Some(targets)) = self.resolved.get(i) else {
                // unresolved: logged at resolve time (change-only), no writes
                continue;
            };
            let order = region.selector.as_ref().and_then(|s| s.order.as_ref());
            // DS-184: on the facing-oriented screen stripe, band mode without a
            // grid-x order uses the configured stripe band count when set
            let columns = if frame == "screen" && self.cfg.screen.width_bands > 0 {
                self.cfg.screen.width_bands
            } else {
                columns
            };
            let colors: Vec<Rgb> = match mode {
                // DS-181: with order by_grid_x (alias by_grid_x_bands) + band mode, the
                // i-th of N resolved modules (ordered by facing grid col) gets the i-th
                // of N facing-x bands of the source frame; the facing band rect is
                // mapped into the raw module-local frame via the source module's rot.
                RegionMode::Band if matches!(order, Some(crate::selector::Order::ByGridX)) => {
                    let n = targets.len();
                    let rot = frame_module_rot(&map, &frame);
                    facing_band_rects(n, rot)
                        .iter()
                        .map(|r| f.region_average(*r))
                        .collect()
                }
                RegionMode::Average => vec![f.region_average(rect)],
                RegionMode::Dominant => vec![f.region_dominant(rect).0],
                RegionMode::Band => f.region_band(rect, columns),
            };
            let smoothed = self.smoothers[i].sample(colors);
            let bri = match brightness {
                Brightness::Peak => band_brightness(&smoothed),
                Brightness::Luminance => {
                    let (_, lum) = f.region_dominant(rect);
                    screen_brightness(lum)
                }
            };
            if primary_bri.is_none() {
                primary_bri = Some(bri);
            }
            let palette = region.selector.as_ref().and_then(|s| s.palette.as_ref());
            let paths: Vec<String> = targets.iter().map(|t| t.path.clone()).collect();
            let pairs = match assign_colors(&paths, &smoothed, &palette.cloned()) {
                Ok(p) => {
                    let key = format!("assignment {i}");
                    if matches!(self.errors.note(&key, false), Some(Transition::Recover)) {
                        log_info!("ds-antilight: assignment {i} resolves again");
                    }
                    p
                }
                Err(e) => {
                    let err = format!("assignment {i}: {e}");
                    let key = format!("assignment {i}");
                    if matches!(self.errors.note(&key, true), Some(Transition::Enter)) {
                        log_warn!("ds-antilight: {err}");
                    }
                    self.last_error = Some(err);
                    continue;
                }
            };
            for (path, color) in pairs {
                if is_led_path(&path) {
                    leds.push((path, color, bri));
                } else if is_backlight_path(&path) {
                    backlights.push((path, bri));
                } else {
                    return Err(format!(
                        "assignment {i}: resolved path {path:?} is neither LED nor backlight"
                    ));
                }
            }
        }
        let plan = FramePlan {
            leds,
            backlights,
            screen_brightness: primary_bri.unwrap_or(self.cfg.min_screen_brightness),
        };
        self.ticks += 1;
        self.writer.offer(plan.clone());
        Ok(plan)
    }

    /// The run loop: tick at `poll_hz` until `duration` elapses (or forever when
    /// `None`). When `watch` is given, the config file is polled each iteration and
    /// reloaded only on a real content change past the min-interval (DS-165).
    /// The writer's drain task must be spawned separately (`writer().run_drain_loop`).
    pub async fn run(
        mut self,
        watch: Option<ConfigWatch>,
        duration: Option<Duration>,
    ) -> Result<(), String> {
        let period = Duration::from_secs_f64(1.0 / self.cfg.poll_hz.max(0.1));
        let mut interval = tokio::time::interval(period);
        let start = Instant::now();
        let mut watch = watch;
        loop {
            interval.tick().await;
            if let Some(d) = duration {
                if start.elapsed() >= d {
                    return Ok(());
                }
            }
            if let Some(w) = watch.as_mut() {
                if let Some(res) = w.poll() {
                    match res {
                        Ok(cfg) => {
                            log_info!(
                                "ds-antilight: config reloaded from {} ({} assignment(s))",
                                w.path().display(),
                                cfg.assignments.len()
                            );
                            if let Err(e) = self.reload_config(cfg) {
                                log_warn!("ds-antilight: config reload rejected, keeping old: {e}");
                            }
                        }
                        Err(e) => {
                            log_warn!("ds-antilight: config reload failed, keeping old: {e}")
                        }
                    }
                }
            }
            match self.tick_once().await {
                Ok(_) => self.last_error = None,
                Err(e) => self.last_error = Some(e),
            }
        }
    }
}

/// Resolve one assignment: concrete `controls` pass through (as single-cell targets),
/// a selector resolves against the live placement map. Errors → `None` (unresolved).
fn resolve_assignment(r: &Region, map: &PlacementMap) -> Option<Vec<Target>> {
    match &r.selector {
        // unresolved selectors -> None; logged change-only by resolve_all's
        // signature comparison
        Some(sel) => resolve(sel, map).ok(),
        None => {
            // concrete legacy paths: order as given
            let kind = r
                .controls
                .first()
                .and_then(|c| {
                    let segs: Vec<&str> = c.trim_start_matches('/').split('/').collect();
                    segs.get(1)
                        .and_then(|k| crate::selector::SelKind::from_name(k))
                })
                .unwrap_or(crate::selector::SelKind::Base);
            Some(
                r.controls
                    .iter()
                    .enumerate()
                    .map(|(i, c)| Target {
                        serial: String::new(),
                        kind,
                        index: i,
                        path: c.clone(),
                        cell: (0, 0),
                        origin: (0, 0),
                    })
                    .collect(),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ErrorDedup;
    use super::Transition;

    #[test]
    fn ds181_rotate_rect_facing_to_raw() {
        use super::{facing_band_rects, rotate_rect_facing_to_raw};
        let approx =
            |a: [f64; 4], b: [f64; 4]| a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < 1e-9);
        // rot 0 is the identity; a full-frame rect maps to itself at any rot
        assert!(approx(
            rotate_rect_facing_to_raw([0.25, 0.1, 0.5, 0.8], 0),
            [0.25, 0.1, 0.5, 0.8]
        ));
        assert!(approx(
            rotate_rect_facing_to_raw([0.0, 0.0, 1.0, 1.0], 90),
            [0.0, 0.0, 1.0, 1.0]
        ));
        // facing = R_rot(local) with the crate's CCW convention, so raw = R_-rot(facing):
        // rot 90: (X,Y) -> (Y, 1-X); a facing-left half [0,0,0.5,1] is the raw bottom half
        assert!(approx(
            rotate_rect_facing_to_raw([0.0, 0.0, 0.5, 1.0], 90),
            [0.0, 0.5, 1.0, 0.5]
        ));
        // rot 180: facing-left half is the raw right half
        assert!(approx(
            rotate_rect_facing_to_raw([0.0, 0.0, 0.5, 1.0], 180),
            [0.5, 0.0, 0.5, 1.0]
        ));
        // rot 270: facing-left half is the raw top half
        assert!(approx(
            rotate_rect_facing_to_raw([0.0, 0.0, 0.5, 1.0], 270),
            [0.0, 0.0, 1.0, 0.5]
        ));
        // facing bands of N=3 (band i = [i/3, 0, 1/3, 1] in facing coords)
        let r0 = facing_band_rects(3, 0);
        assert!(approx(r0[0], [0.0, 0.0, 1.0 / 3.0, 1.0]));
        assert!(approx(r0[1], [1.0 / 3.0, 0.0, 1.0 / 3.0, 1.0]));
        assert!(approx(r0[2], [2.0 / 3.0, 0.0, 1.0 / 3.0, 1.0]));
        // at rot 90 the facing bands are raw horizontal strips, reversed
        let r90 = facing_band_rects(3, 90);
        assert!(approx(r90[0], [0.0, 2.0 / 3.0, 1.0, 1.0 / 3.0]));
        assert!(approx(r90[2], [0.0, 0.0, 1.0, 1.0 / 3.0]));
        // at rot 180 facing band order reverses along raw x
        let r180 = facing_band_rects(3, 180);
        assert!(approx(r180[0], [2.0 / 3.0, 0.0, 1.0 / 3.0, 1.0]));
        // at rot 270 facing band i is raw strip [0, i/3, 1, 1/3]
        let r270 = facing_band_rects(3, 270);
        assert!(approx(r270[0], [0.0, 0.0, 1.0, 1.0 / 3.0]));
        assert!(approx(r270[2], [0.0, 2.0 / 3.0, 1.0, 1.0 / 3.0]));
        // n = 0 clamps to one band
        assert_eq!(facing_band_rects(0, 0).len(), 1);
    }

    #[test]
    fn ds181_frame_module_rot_lookup() {
        use super::frame_module_rot;
        use serde_json::json;
        let map = crate::placement::PlacementMap::from_devices(&json!({
            "K": {"kind": "keys", "slot": "2-3", "connection": "connected",
                  "placement": {"col": 2, "row": 0, "rot": 90, "grid": {"cols": 4, "rows": 6}, "base": "vertical"}},
            "D": {"kind": "dial", "slot": "1-2-3", "connection": "connected",
                  "placement": {"col": 0, "row": 0, "rot": 0, "grid": {"cols": 4, "rows": 6}, "base": "vertical"}}
        }));
        assert_eq!(frame_module_rot(&map, "keys"), 90);
        assert_eq!(frame_module_rot(&map, "key:3"), 90);
        assert_eq!(frame_module_rot(&map, "dial"), 0);
        // DS-184: the screen stripe and the camera are facing-oriented (rot 0)
        assert_eq!(frame_module_rot(&map, "screen"), 0);
        assert_eq!(frame_module_rot(&map, "camera"), 0);
    }

    #[test]
    fn per_target_warn_dedup_and_recovery() {
        // DS-179: alternating two failing targets must produce exactly ONE
        // Enter (warn) per target, not one per tick
        let mut d = ErrorDedup::default();
        assert!(matches!(
            d.note("frame keys", true),
            Some(Transition::Enter)
        ));
        assert!(matches!(
            d.note("frame dial", true),
            Some(Transition::Enter)
        ));
        for _ in 0..50 {
            assert!(d.note("frame keys", true).is_none());
            assert!(d.note("frame dial", true).is_none());
        }
        // recovery: exactly one Recover (info) per target, then silent
        assert!(matches!(
            d.note("frame keys", false),
            Some(Transition::Recover)
        ));
        assert!(d.note("frame keys", false).is_none());
        assert!(matches!(
            d.note("frame dial", false),
            Some(Transition::Recover)
        ));
        // a NEW failure after recovery warns again
        assert!(matches!(
            d.note("frame keys", true),
            Some(Transition::Enter)
        ));
        assert!(d.note("frame keys", true).is_none());
    }

    use super::*;

    #[test]
    fn source_region_override_wins() {
        let mut r = Region {
            frame: "dial".into(),
            rect: [0.0, 0.0, 1.0, 1.0],
            mode: RegionMode::Average,
            columns: 1,
            brightness: Brightness::Peak,
            controls: vec![],
            selector: Some(crate::selector::Selector {
                kind: crate::selector::SelKind::Knobs,
                slot: None,
                order: None,
                palette: None,
                source_region: Some(crate::selector::SourceRegion {
                    frame: "keys".into(),
                    rect: [0.0, 0.0, 0.5, 1.0],
                    mode: RegionMode::Band,
                    columns: 3,
                    brightness: Brightness::Luminance,
                }),
            }),
        };
        let (f, rect, mode, cols, bri) = Pipeline::source_of(&r);
        assert_eq!(f, "keys");
        assert_eq!(rect, [0.0, 0.0, 0.5, 1.0]);
        assert_eq!(mode, RegionMode::Band);
        assert_eq!(cols, 3);
        assert_eq!(bri, Brightness::Luminance);
        r.selector.as_mut().unwrap().source_region = None;
        let (f2, _, _, _, _) = Pipeline::source_of(&r);
        assert_eq!(f2, "dial");
    }
}
