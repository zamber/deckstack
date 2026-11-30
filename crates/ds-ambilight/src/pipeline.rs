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
use crate::source::{Camera, ScreenFrames};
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
    /// Signature of the resolved set at last log time (change-only logging, DS-165).
    last_resolved_sig: Vec<Option<Vec<String>>>,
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
        );
        let source = match cfg.source {
            SourceKind::ScreenFrames => {
                let token = std::fs::read_to_string(token_file)
                    .map_err(|e| format!("cannot read token file: {e}"))?;
                match cfg.preview_port {
                    // explicit port: static
                    Some(port) => {
                        Source::Frames(ScreenFrames::new(port, token.trim().to_string(), None))
                    }
                    // DS-179: no explicit port -> resolve <socket-dir>/http.port
                    // now and re-read it on every reconnect (the daemon republishes
                    // it on restart with a new port)
                    None => {
                        let pf = socket
                            .parent()
                            .map(|d| d.join("http.port"))
                            .ok_or("preview_port not set and socket has no directory")?;
                        let port = crate::source::resolve_port_file(&pf).ok_or(
                            "preview_port not set and <socket-dir>/http.port missing/unreadable",
                        )?;
                        Source::Frames(ScreenFrames::new(port, token.trim().to_string(), Some(pf)))
                    }
                }
            }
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
        let sig: Vec<Option<Vec<String>>> = new
            .iter()
            .map(|r| {
                r.as_ref()
                    .map(|ts| ts.iter().map(|t| t.path.clone()).collect())
            })
            .collect();
        for (i, (old, new_s)) in self.last_resolved_sig.iter().zip(sig.iter()).enumerate() {
            if old != new_s {
                match new_s {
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
            Source::Frames(s) => s.sample(target).await,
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
            let colors: Vec<Rgb> = match mode {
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
            // resolve targets for this assignment (concrete paths or live selector)
            let Some(Some(targets)) = self.resolved.get(i) else {
                // unresolved: logged at resolve time (change-only), no writes
                continue;
            };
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
