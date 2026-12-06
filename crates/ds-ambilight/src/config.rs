//! Config: the JSON file in the daemon data dir (`ambilight.json`) mapping frame
//! regions to LED/backlight controls, plus source/tuning knobs.
//!
//! Hard rule enforced here AND in the writer: **only LED/backlight state paths are
//! writable** — `/controls/base/led`, `/controls/{knobs,faders,rollers}/<n>/led`, and
//! (in `screen_backlight_paths` only) `/controls/keys/<0-14>/brightness` and
//! `/controls/dial/brightness`. Anything else is rejected at load time, so the
//! helper can never write arbitrary state.

use crate::color::parse_hex;
use crate::selector::{SelKind, Selector};
use crate::watch::WatchCfg;
use serde::{Deserialize, Serialize};

/// Frame source: deck screen frames over `/preview/ws` (default), the monitor's
/// bottom stripe via a screen capture (DS-184), or a camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    /// Poll the `frame` op of the daemon's read-only preview WS for `targets`.
    #[default]
    ScreenFrames,
    /// DS-184: capture the bottom stripe of the primary monitor (wf-recorder /
    /// ffmpeg pipewire / ffmpeg x11grab, detected at runtime). The stripe is
    /// facing-oriented, so band rects use rot 0 for this frame.
    Screen,
    /// `ffmpeg -f v4l2 … -f rawvideo` pipe from a camera device.
    Camera,
}

/// How a region's pixels become a colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RegionMode {
    /// Mean colour of the region (one control).
    #[default]
    Average,
    /// Dominant hue-bin colour of the region (one control) — salon-deck `screen_colour`.
    Dominant,
    /// `columns` vertical slice averages (band) — salon-deck `band_colors`; needs
    /// exactly `columns` controls.
    Band,
}

/// How a region's brightness is derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Brightness {
    /// Peak relative luminance of the region colours, clamped 20..100
    /// (`deck_backlight.band_brightness`).
    #[default]
    Peak,
    /// `15 + 105·mean luminance`, clamped 15..100 (`deck_backlight.screen_target`).
    Luminance,
}

/// One assignment: a frame region mapped to LED/backlight targets, either by concrete
/// control paths (`controls`, the legacy form — still accepted and validated against
/// the allow-list) or by a **placement-aware selector** (`selector`, the documented
/// default — resolved against live `/devices` placement on every placement change,
/// DS-159). Exactly one of the two must be present.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Region {
    /// Frame target: `keys` | `dial` | `key:<0-14>` (S6 vocabulary), or `camera` for
    /// the camera source. (The selector's own `source_region` overrides this.)
    pub frame: String,
    /// Fractional rectangle `[fx, fy, fw, fh]` of the frame, each 0..1.
    #[serde(default = "default_full")]
    pub rect: [f64; 4],
    #[serde(default)]
    pub mode: RegionMode,
    /// Band columns (band mode only).
    #[serde(default = "default_one")]
    pub columns: usize,
    #[serde(default)]
    pub brightness: Brightness,
    /// Concrete LED control paths this region drives (legacy form): exactly one for
    /// average/dominant, exactly `columns` for band. Must be empty when `selector` is
    /// set.
    #[serde(default)]
    pub controls: Vec<String>,
    /// DS-159 placement-aware target selector. When present, `controls` must be empty
    /// and the paths are resolved live from `/devices[].placement`.
    #[serde(default)]
    pub selector: Option<Selector>,
}

fn default_full() -> [f64; 4] {
    [0.0, 0.0, 1.0, 1.0]
}
fn default_one() -> usize {
    1
}

/// Camera source settings (source = `camera`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CameraCfg {
    /// e.g. `/dev/video1`.
    #[serde(default = "default_device")]
    pub device: String,
    #[serde(default = "default_w")]
    pub width: u32,
    #[serde(default = "default_h")]
    pub height: u32,
    /// Capture rate requested from ffmpeg.
    #[serde(default = "default_fps")]
    pub fps: u32,
}

fn default_device() -> String {
    "/dev/video0".to_string()
}
fn default_w() -> u32 {
    640
}
fn default_h() -> u32 {
    480
}
fn default_fps() -> u32 {
    10
}

impl Default for CameraCfg {
    fn default() -> Self {
        Self {
            device: default_device(),
            width: default_w(),
            height: default_h(),
            fps: default_fps(),
        }
    }
}

/// DS-184 screen source settings (source = `screen`): capture the bottom stripe
/// of the primary monitor and treat it as the `screen` frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenCfg {
    /// Bottom fraction of the screen height to capture, default 0.08 (bottom 8%).
    #[serde(default = "default_stripe")]
    pub stripe: f64,
    /// Capture rate, default 5 Hz (D-Bus screenshots are slower than video).
    #[serde(default = "default_screen_fps")]
    pub fps: u32,
    /// Band count override for `band`-mode assignments on the `screen` frame when
    /// the selector does not order by grid x; 0 = use the assignment's `columns`.
    #[serde(default)]
    pub width_bands: usize,
    /// DS-188: explicit backend override ("kwin-screenshot" | "wf-recorder" |
    /// "pipewire" | "x11grab" | "kmsgrab"). kmsgrab is ONLY reachable through
    /// this field, never auto-detected.
    #[serde(default)]
    pub backend: Option<String>,
    /// DS-189: re-probe the screen backend every this many seconds while none is
    /// running (boot race: no session bus/KWin yet), default 10.
    #[serde(default = "default_reprobe_secs")]
    pub reprobe_secs: u64,
    /// DS-189: tear down and re-probe after this many consecutive all-black
    /// stripe frames (backend started too early / wrong backend), default 5.
    #[serde(default = "default_black_ticks")]
    pub black_ticks: u32,
    /// DS-191: which `org.kde.KWin.ScreenShot2` method the KWin backend calls:
    /// `"active-screen"` (default — `CaptureActiveScreen`; `CaptureWorkspace`
    /// returns an all-zero buffer on some KWin builds) | `"workspace"` |
    /// `"screen:<output-name>"` (e.g. `"screen:DP-1"` → `CaptureScreen`).
    /// Unknown values are rejected at load (serde) and in `validate`.
    #[serde(default)]
    pub kwin_method: crate::source::KwinMethod,
    /// DS-191: how long a backend that fired the black-streak is blacklisted
    /// before it becomes eligible again, default 300 s.
    #[serde(default = "default_blacklist_secs")]
    pub blacklist_secs: u64,
}

fn default_reprobe_secs() -> u64 {
    10
}
fn default_black_ticks() -> u32 {
    5
}
fn default_blacklist_secs() -> u64 {
    300
}

fn default_stripe() -> f64 {
    0.08
}
fn default_screen_fps() -> u32 {
    5
}

impl Default for ScreenCfg {
    fn default() -> Self {
        Self {
            stripe: default_stripe(),
            fps: default_screen_fps(),
            width_bands: 0,
            backend: None,
            reprobe_secs: default_reprobe_secs(),
            black_ticks: default_black_ticks(),
            kwin_method: crate::source::KwinMethod::default(),
            blacklist_secs: default_blacklist_secs(),
        }
    }
}

/// The whole ambilight config (`<data-dir>/ambilight.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub source: SourceKind,
    /// Preview port override; when absent it is resolved from `<socket-dir>/http.port`
    /// at startup and re-read on every WS reconnect (DS-179: the daemon republishes
    /// the file on restart with a new port).
    pub preview_port: Option<u16>,
    /// Frame poll rate (screen-frames source), default 10 Hz.
    #[serde(default = "default_poll_hz")]
    pub poll_hz: f64,
    /// Frame targets to poll (`keys`, `dial`, `key:N`); `camera` is implied for the
    /// camera source.
    #[serde(default = "default_targets")]
    pub targets: Vec<String>,
    /// The light assignments (`assignments`; the legacy key `regions` is accepted as
    /// an alias). Each maps a frame region to concrete LED paths or a live selector.
    #[serde(default = "default_assignments", alias = "regions")]
    pub assignments: Vec<Region>,
    /// EMA smoothing alpha (salon-deck BandSampler uses 0.35).
    #[serde(default = "default_alpha")]
    pub smoothing_alpha: f64,
    /// Snap-to-sample when any channel jumps more than this (salon-deck: 60).
    #[serde(default = "default_jump")]
    pub jump_threshold: u8,
    /// Writer skips writes when every channel changes less than this (deck_backlight.changed: 8).
    #[serde(default = "default_change")]
    pub change_threshold: u8,
    /// LED brightness floor (write_frame: max(4, bri)).
    #[serde(default = "default_min_led")]
    pub min_led_brightness: u8,
    /// Screen backlight floor (write_frame min_screen_brightness: 18).
    #[serde(default = "default_min_screen")]
    pub min_screen_brightness: u8,
    /// Screen backlight paths written with the primary brightness (salon-deck writes
    /// `/controls/keys/0/brightness` and `/controls/dial/brightness`).
    #[serde(default = "default_backlight_paths")]
    pub screen_backlight_paths: Vec<String>,
    /// Writer drain rate, default 20 Hz (ColourWriter frame_seconds = 0.05).
    #[serde(default = "default_writer_hz")]
    pub writer_hz: f64,
    /// Max `set` ops per drained frame, default 3 (ColourWriter max_calls).
    #[serde(default = "default_max_sets")]
    pub max_sets_per_frame: usize,
    /// DS-165 hard cap: max state writes (set ops) per second across all drains;
    /// beyond the cap writes are dropped (counted) and retried on later drains.
    #[serde(default = "default_max_writes_per_sec")]
    pub max_writes_per_sec: u32,
    /// DS-187: backlight brightness (keys/dial) is quantized to steps of this
    /// many points before writing, default 5.
    #[serde(default = "default_brightness_step")]
    pub brightness_step: u8,
    /// DS-187: a quantized backlight value is only written when it moved at least
    /// this many points from the last written value, default 2.
    #[serde(default = "default_brightness_min_delta")]
    pub brightness_min_delta: u8,
    /// DS-190: hysteresis in RAW brightness units: while the raw value stays within
    /// this distance of the raw value that produced the last written bucket, the
    /// bucket is kept — so boundary oscillation (raw hovering at a step edge) can
    /// never flip the quantized value. Default 2, 0 disables.
    #[serde(default = "default_brightness_hysteresis")]
    pub brightness_hysteresis: u8,
    /// DS-165 config watch: reload ambilight.json only on real content change,
    /// at most once per min_interval_ms.
    #[serde(default)]
    pub watch: WatchCfg,
    #[serde(default)]
    pub camera: CameraCfg,
    /// DS-184 screen-capture source settings (source = `screen`).
    #[serde(default)]
    pub screen: ScreenCfg,
}

fn default_max_writes_per_sec() -> u32 {
    10
}

fn default_brightness_step() -> u8 {
    5
}
fn default_brightness_min_delta() -> u8 {
    2
}
fn default_brightness_hysteresis() -> u8 {
    2
}

fn default_poll_hz() -> f64 {
    10.0
}
fn default_targets() -> Vec<String> {
    vec!["keys".to_string()]
}
fn default_alpha() -> f64 {
    0.35
}
fn default_jump() -> u8 {
    60
}
fn default_change() -> u8 {
    8
}
fn default_min_led() -> u8 {
    4
}
fn default_min_screen() -> u8 {
    18
}
fn default_backlight_paths() -> Vec<String> {
    vec![
        "/controls/keys/0/brightness".to_string(),
        "/controls/dial/brightness".to_string(),
    ]
}
fn default_writer_hz() -> f64 {
    20.0
}
fn default_max_sets() -> usize {
    3
}

/// The salon-deck default, in the DS-159 selector form: whole keys panel → base LED
/// (dominant colour), a 3-column band across the knob ring ordered left-to-right on
/// the grid, plus the two screen backlight paths.
fn default_assignments() -> Vec<Region> {
    vec![
        Region {
            frame: "keys".into(),
            rect: [0.0, 0.0, 1.0, 1.0],
            mode: RegionMode::Dominant,
            columns: 1,
            brightness: Brightness::Luminance,
            controls: vec![],
            selector: Some(Selector {
                kind: SelKind::Base,
                slot: None,
                order: None,
                palette: None,
                source_region: None,
            }),
        },
        Region {
            frame: "keys".into(),
            rect: [0.0, 0.0, 1.0, 1.0],
            mode: RegionMode::Band,
            columns: 3,
            brightness: Brightness::Peak,
            controls: vec![],
            selector: Some(Selector {
                kind: SelKind::Knobs,
                slot: None,
                order: Some(crate::selector::Order::ByGridX),
                palette: None,
                source_region: None,
            }),
        },
    ]
}

impl Default for Config {
    fn default() -> Self {
        Self {
            source: SourceKind::default(),
            preview_port: None,
            poll_hz: default_poll_hz(),
            targets: default_targets(),
            assignments: default_assignments(),
            smoothing_alpha: default_alpha(),
            jump_threshold: default_jump(),
            change_threshold: default_change(),
            min_led_brightness: default_min_led(),
            min_screen_brightness: default_min_screen(),
            screen_backlight_paths: default_backlight_paths(),
            writer_hz: default_writer_hz(),
            max_sets_per_frame: default_max_sets(),
            max_writes_per_sec: default_max_writes_per_sec(),
            watch: WatchCfg::default(),
            brightness_step: default_brightness_step(),
            brightness_min_delta: default_brightness_min_delta(),
            brightness_hysteresis: default_brightness_hysteresis(),
            camera: CameraCfg::default(),
            screen: ScreenCfg::default(),
        }
    }
}

/// Whether `path` is a writable **LED** state path (region controls).
pub fn is_led_path(path: &str) -> bool {
    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match segs.as_slice() {
        ["controls", "base", "led"] => true,
        ["controls", kind @ ("knobs" | "faders" | "rollers"), n, "led"] => {
            let max = match *kind {
                "knobs" => 2,
                "faders" => 4,
                _ => 1,
            };
            n.parse::<u32>().is_ok_and(|v| v <= max)
        }
        _ => false,
    }
}

/// Whether `path` is a writable **screen backlight** path (only allowed in
/// `screen_backlight_paths`, never as a region control).
pub fn is_backlight_path(path: &str) -> bool {
    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match segs.as_slice() {
        ["controls", "dial", "brightness"] => true,
        ["controls", "keys", n, "brightness"] => n.parse::<u32>().is_ok_and(|v| v <= 14),
        _ => false,
    }
}

impl Config {
    /// Load a config file over the defaults (missing file → defaults).
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let v: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| format!("bad JSON in {}: {e}", path.display()))?;
        let cfg: Config = serde_json::from_value(v)
            .map_err(|e| format!("bad config in {}: {e}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Reject anything that is not an LED/backlight mapping (never write other state).
    pub fn validate(&self) -> Result<(), String> {
        if !(0.1..=30.0).contains(&self.poll_hz) {
            return Err(format!("poll_hz {} out of range", self.poll_hz));
        }
        if !(1.0..=60.0).contains(&self.writer_hz) {
            return Err(format!("writer_hz {} out of range", self.writer_hz));
        }
        if self.max_sets_per_frame == 0 {
            return Err("max_sets_per_frame must be >= 1".into());
        }
        if self.max_writes_per_sec == 0 {
            return Err("max_writes_per_sec must be >= 1".into());
        }
        if self.watch.enabled && self.watch.poll_ms < 20 {
            return Err("watch.poll_ms must be >= 20".into());
        }
        if !(1..=20).contains(&self.brightness_step) {
            return Err(format!(
                "brightness_step {} out of range 1..=20",
                self.brightness_step
            ));
        }
        if !(1..=20).contains(&self.brightness_min_delta) {
            return Err(format!(
                "brightness_min_delta {} out of range 1..=20",
                self.brightness_min_delta
            ));
        }
        if !(0..=20).contains(&self.brightness_hysteresis) {
            return Err(format!(
                "brightness_hysteresis {} out of range 0..=20",
                self.brightness_hysteresis
            ));
        }
        if self.source == SourceKind::Screen {
            if !(0.01..=0.5).contains(&self.screen.stripe) {
                return Err(format!(
                    "screen.stripe {} out of range 0.01..=0.5",
                    self.screen.stripe
                ));
            }
            if self.screen.fps == 0 || self.screen.fps > 60 {
                return Err(format!(
                    "screen.fps {} out of range 1..=60",
                    self.screen.fps
                ));
            }
            if !(1..=3600).contains(&self.screen.reprobe_secs) {
                return Err(format!(
                    "screen.reprobe_secs {} out of range 1..=3600",
                    self.screen.reprobe_secs
                ));
            }
            if !(1..=600).contains(&self.screen.black_ticks) {
                return Err(format!(
                    "screen.black_ticks {} out of range 1..=600",
                    self.screen.black_ticks
                ));
            }
            // DS-191: reject unknown kwin_method values (also rejected by serde at
            // parse; this guards programmatic construction)
            if crate::source::KwinMethod::parse(&self.screen.kwin_method.as_str()).is_none() {
                return Err(format!(
                    "screen.kwin_method {:?} unknown (\"active-screen\" | \"workspace\" | \"screen:<output-name>\")",
                    self.screen.kwin_method.as_str()
                ));
            }
            if !(1..=86400).contains(&self.screen.blacklist_secs) {
                return Err(format!(
                    "screen.blacklist_secs {} out of range 1..=86400",
                    self.screen.blacklist_secs
                ));
            }
            if let Some(b) = &self.screen.backend {
                if crate::source::ScreenBackend::from_config(b).is_none() {
                    return Err(format!(
                        "screen.backend {b:?} unknown (kwin-screenshot | wf-recorder | pipewire | x11grab | kmsgrab)"
                    ));
                }
            }
        }
        for t in &self.targets {
            if !valid_frame_target(t) {
                return Err(format!(
                    "bad frame target {t:?} (keys | dial | key:0-14 | screen)"
                ));
            }
        }
        if self.assignments.is_empty() {
            return Err("assignments must not be empty".into());
        }
        for (i, r) in self.assignments.iter().enumerate() {
            // effective source region (the selector's source_region overrides)
            let (frame, rect, mode, columns) = match &r.selector {
                Some(sel) if sel.source_region.is_some() => {
                    let sr = sel.source_region.as_ref().unwrap();
                    (sr.frame.as_str(), sr.rect, sr.mode, sr.columns)
                }
                _ => (r.frame.as_str(), r.rect, r.mode, r.columns),
            };
            if frame != "camera" && !valid_frame_target(frame) {
                return Err(format!(
                    "assignment {i}: bad frame {frame:?} (keys | dial | key:0-14 | screen | camera)"
                ));
            }
            for v in rect {
                if !(0.0..=1.0).contains(&v) {
                    return Err(format!(
                        "assignment {i}: rect values must be 0..1, got {rect:?}"
                    ));
                }
            }
            if rect[0] + rect[2] > 1.0 + 1e-9 || rect[1] + rect[3] > 1.0 + 1e-9 {
                return Err(format!("assignment {i}: rect exceeds the frame: {rect:?}"));
            }
            if mode == RegionMode::Band && columns == 0 {
                return Err(format!("assignment {i}: band needs columns >= 1"));
            }
            match &r.selector {
                Some(sel) => {
                    if !r.controls.is_empty() {
                        return Err(format!(
                            "assignment {i}: controls and selector are mutually exclusive"
                        ));
                    }
                    if let Some(slot) = &sel.slot {
                        if slot.is_empty() || !slot.chars().all(|c| c.is_ascii_digit() || c == '-')
                        {
                            return Err(format!(
                                "assignment {i}: bad slot {slot:?} (port path, e.g. 1-2-3)"
                            ));
                        }
                    }
                    if let Some(crate::selector::Palette::Colors { colors }) = &sel.palette {
                        if colors.is_empty() {
                            return Err(format!("assignment {i}: palette colors empty"));
                        }
                        for c in colors {
                            if parse_hex(c).is_none() {
                                return Err(format!(
                                    "assignment {i}: bad palette colour {c:?} (want #rrggbb)"
                                ));
                            }
                        }
                    }
                }
                None => {
                    let want = match mode {
                        RegionMode::Band => columns.max(1),
                        _ => 1,
                    };
                    if r.controls.len() != want {
                        return Err(format!(
                            "assignment {i}: mode {mode:?} needs {want} control(s), got {}",
                            r.controls.len()
                        ));
                    }
                    for c in &r.controls {
                        if !is_led_path(c) {
                            return Err(format!(
                                "assignment {i}: control {c:?} is not an LED path \
                                 (/controls/base/led or /controls/{{knobs,faders,rollers}}/<n>/led)"
                            ));
                        }
                    }
                }
            }
        }
        for p in &self.screen_backlight_paths {
            if !is_backlight_path(p) {
                return Err(format!(
                    "screen_backlight_paths entry {p:?} is not /controls/keys/<0-14>/brightness \
                     or /controls/dial/brightness"
                ));
            }
        }
        Ok(())
    }
}

/// Frame-target vocabulary (`keys` | `dial` | `key:<0-14>` | `screen`).
pub fn valid_frame_target(t: &str) -> bool {
    match t {
        "keys" | "dial" | "screen" => true,
        _ => t
            .strip_prefix("key:")
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| n < 15),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ds187_brightness_quantization_defaults_validate_and_serialize() {
        let cfg = Config::default();
        assert_eq!(cfg.brightness_step, 5);
        assert_eq!(cfg.brightness_min_delta, 2);
        let v = serde_json::to_value(&cfg).unwrap();
        assert_eq!(v["brightness_step"], 5, "--dump-config shows it");
        assert_eq!(v["brightness_min_delta"], 2);
        assert_eq!(v["brightness_hysteresis"], 2, "DS-190 default");
        let bad = Config {
            brightness_hysteresis: 99,
            ..Config::default()
        };
        assert!(bad.validate().is_err());
        let bad = Config {
            brightness_step: 0,
            ..Config::default()
        };
        assert!(bad.validate().is_err());
        let bad = Config {
            brightness_min_delta: 99,
            ..Config::default()
        };
        assert!(bad.validate().is_err());
        let c: Config = serde_json::from_str(
            r#"{"assignments":[{"frame":"keys","rect":[0,0,1,1],"mode":"average","controls":["/controls/base/led"]}],"brightness_step":10,"brightness_min_delta":3}"#,
        )
        .unwrap();
        assert_eq!(c.brightness_step, 10);
        assert_eq!(c.brightness_min_delta, 3);
        c.validate().unwrap();
    }

    #[test]
    fn led_and_backlight_path_allowlist() {
        assert!(is_led_path("/controls/base/led"));
        assert!(is_led_path("/controls/knobs/0/led"));
        assert!(is_led_path("/controls/knobs/2/led"));
        assert!(!is_led_path("/controls/knobs/3/led"));
        assert!(is_led_path("/controls/faders/4/led"));
        assert!(!is_led_path("/controls/faders/5/led"));
        assert!(is_led_path("/controls/rollers/1/led"));
        assert!(!is_led_path("/controls/rollers/2/led"));
        assert!(!is_led_path("/controls/keys/0/led")); // keys have brightness, not led
        assert!(!is_led_path("/controls/keys/0/image"));
        assert!(!is_led_path("/bindings"));
        assert!(!is_led_path("/controls/base/brightness"));
        assert!(is_backlight_path("/controls/keys/0/brightness"));
        assert!(is_backlight_path("/controls/keys/14/brightness"));
        assert!(!is_backlight_path("/controls/keys/15/brightness"));
        assert!(is_backlight_path("/controls/dial/brightness"));
        assert!(!is_backlight_path("/controls/base/led"));
    }

    #[test]
    fn default_config_is_valid() {
        Config::default().validate().unwrap();
    }

    #[test]
    fn ds191_kwin_method_and_blacklist_secs_validate_and_dump() {
        use crate::source::KwinMethod;
        let cfg = Config::default();
        assert_eq!(cfg.screen.kwin_method, KwinMethod::ActiveScreen);
        assert_eq!(cfg.screen.blacklist_secs, 300);
        cfg.validate().unwrap();
        // --dump-config shows the defaults
        let v = serde_json::to_value(&cfg).unwrap();
        assert_eq!(v["screen"]["kwin_method"], "active-screen");
        assert_eq!(v["screen"]["blacklist_secs"], 300);
        // all three forms load
        for (s, want) in [
            ("active-screen", KwinMethod::ActiveScreen),
            ("workspace", KwinMethod::Workspace),
            ("screen:DP-1", KwinMethod::Screen("DP-1".into())),
        ] {
            let c: Config = serde_json::from_str(&format!(
                r#"{{"source":"screen","screen":{{"kwin_method":"{s}"}}}}"#
            ))
            .unwrap();
            assert_eq!(c.screen.kwin_method, want, "{s}");
            c.validate().unwrap();
            // round-trips through --dump-config as the same string
            assert_eq!(
                serde_json::to_value(&c).unwrap()["screen"]["kwin_method"],
                serde_json::json!(s)
            );
        }
        // unknown values rejected at load
        for bad in ["bogus", "screen:", "active_screen", "SCREEN:DP-1", ""] {
            let r: Result<Config, _> = serde_json::from_str(&format!(
                r#"{{"source":"screen","screen":{{"kwin_method":"{bad}"}}}}"#
            ));
            assert!(r.is_err(), "{bad:?} must be rejected at load");
        }
        // blacklist_secs validated >= 1
        let bad = Config {
            screen: crate::ScreenCfg {
                blacklist_secs: 0,
                ..Default::default()
            },
            ..Config::default()
        };
        let mut bad = bad;
        bad.source = SourceKind::Screen;
        assert!(bad.validate().is_err());
        let bad: Config =
            serde_json::from_str(r#"{"source":"screen","screen":{"blacklist_secs":0}}"#).unwrap();
        assert!(bad.validate().is_err());
        let ok: Config =
            serde_json::from_str(r#"{"source":"screen","screen":{"blacklist_secs":1}}"#).unwrap();
        assert_eq!(ok.screen.blacklist_secs, 1);
        ok.validate().unwrap();
    }

    #[test]
    fn config_rejects_non_led_controls() {
        let mut cfg = Config::default();
        let mut a = cfg.assignments[0].clone();
        a.selector = None;
        a.controls = vec!["/controls/keys/0/image".into()];
        cfg.assignments[0] = a;
        assert!(cfg.validate().is_err());
        let mut cfg = Config::default();
        let mut a = cfg.assignments[0].clone();
        a.selector = None;
        a.controls = vec!["/settings/x".into()];
        cfg.assignments[0] = a;
        assert!(cfg.validate().is_err());
        cfg = Config {
            screen_backlight_paths: vec!["/controls/base/led".into()],
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
        // legacy concrete band: columns must match controls
        let mut cfg = Config::default();
        let mut a = cfg.assignments[1].clone();
        a.selector = None;
        a.controls = vec!["/controls/knobs/0/led".into()]; // band of 3 needs 3
        cfg.assignments[1] = a;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn selector_and_controls_are_mutually_exclusive() {
        let mut cfg = Config::default();
        cfg.assignments[0].controls = vec!["/controls/base/led".into()];
        assert!(
            cfg.validate().is_err(),
            "selector + controls must be rejected"
        );
    }

    #[test]
    fn default_config_uses_selectors() {
        let cfg = Config::default();
        assert!(cfg
            .assignments
            .iter()
            .all(|a| a.selector.is_some() && a.controls.is_empty()));
        assert_eq!(
            cfg.assignments[0].selector.as_ref().unwrap().kind,
            SelKind::Base
        );
        assert_eq!(
            cfg.assignments[1].selector.as_ref().unwrap().kind,
            SelKind::Knobs
        );
        cfg.validate().unwrap();
        // --dump-config shows the new schema
        let text = serde_json::to_string_pretty(&cfg).unwrap();
        assert!(text.contains("\"assignments\""), "{text}");
        assert!(text.contains("\"selector\""), "{text}");
    }

    #[test]
    fn legacy_regions_key_is_accepted_as_alias() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ambilight.json");
        std::fs::write(
            &p,
            r#"{"regions":[{"frame":"keys","mode":"band","columns":2,
                 "controls":["/controls/knobs/0/led","/controls/knobs/1/led"]}]}"#,
        )
        .unwrap();
        let cfg = Config::load(&p).unwrap();
        assert_eq!(cfg.assignments.len(), 1);
        assert_eq!(cfg.assignments[0].controls.len(), 2);
        assert!(cfg.assignments[0].selector.is_none());
        cfg.validate().unwrap();
    }

    #[test]
    fn selector_config_loads_and_validates() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ambilight.json");
        std::fs::write(
            &p,
            r#"{"assignments":[
                {"frame":"keys","mode":"dominant","selector":{"kind":"base"}},
                {"frame":"keys","mode":"band","columns":3,
                 "selector":{"kind":"knobs","slot":"1-2-3","order":"by_grid_x","palette":"gradient"}},
                {"frame":"dial","mode":"average",
                 "selector":{"kind":"dial","order":"by_distance_to_cell:[2,1]",
                             "source_region":{"frame":"keys","rect":[0,0,0.5,1],"mode":"average"}}}
            ]}"#,
        )
        .unwrap();
        let cfg = Config::load(&p).unwrap();
        assert_eq!(cfg.assignments.len(), 3);
        assert_eq!(
            cfg.assignments[1]
                .selector
                .as_ref()
                .unwrap()
                .slot
                .as_deref(),
            Some("1-2-3")
        );
        assert_eq!(
            cfg.assignments[2]
                .selector
                .as_ref()
                .unwrap()
                .source_region
                .as_ref()
                .unwrap()
                .rect,
            [0.0, 0.0, 0.5, 1.0]
        );
        // bad palette colour rejected at load
        let bad = dir.path().join("bad.json");
        std::fs::write(
            &bad,
            r#"{"assignments":[{"frame":"keys","selector":{"kind":"knobs","palette":{"colors":["red"]}}}]}"#,
        )
        .unwrap();
        assert!(Config::load(&bad).is_err());
        // bad order rejected at load (serde)
        let bad2 = dir.path().join("bad2.json");
        std::fs::write(
            &bad2,
            r#"{"assignments":[{"frame":"keys","selector":{"kind":"knobs","order":"sideways"}}]}"#,
        )
        .unwrap();
        assert!(Config::load(&bad2).is_err());
    }

    #[test]
    fn config_loads_json_over_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ambilight.json");
        std::fs::write(
            &p,
            r#"{"source":"camera","poll_hz":5,"regions":[
                {"frame":"camera","mode":"band","columns":3,
                 "controls":["/controls/knobs/0/led","/controls/knobs/1/led","/controls/faders/0/led"]}
            ]}"#,
        )
        .unwrap();
        let cfg = Config::load(&p).unwrap();
        assert_eq!(cfg.source, SourceKind::Camera);
        assert_eq!(cfg.poll_hz, 5.0);
        assert_eq!(cfg.assignments.len(), 1);
        assert_eq!(cfg.assignments[0].columns, 3);
        // missing file -> defaults
        let cfg2 = Config::load(&dir.path().join("nope.json")).unwrap();
        assert_eq!(cfg2.source, SourceKind::ScreenFrames);
    }
}
