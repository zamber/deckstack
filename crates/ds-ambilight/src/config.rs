//! Config: the JSON file in the daemon data dir (`ambilight.json`) mapping frame
//! regions to LED/backlight controls, plus source/tuning knobs.
//!
//! Hard rule enforced here AND in the writer: **only LED/backlight state paths are
//! writable** — `/controls/base/led`, `/controls/{knobs,faders,rollers}/<n>/led`, and
//! (in `screen_backlight_paths` only) `/controls/keys/<0-14>/brightness` and
//! `/controls/dial/brightness`. Anything else is rejected at load time, so the
//! helper can never write arbitrary state.

use crate::color::parse_hex;
use serde::{Deserialize, Serialize};

/// Frame source: deck screen frames over `/preview/ws` (default) or a camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    /// Poll the `frame` op of the daemon's read-only preview WS for `targets`.
    #[default]
    ScreenFrames,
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

/// One region of one frame target mapped to one or more LED controls.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Region {
    /// Frame target: `keys` | `dial` | `key:<0-14>` (S6 vocabulary), or `camera` for
    /// the camera source.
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
    /// LED control paths this region drives: exactly one for average/dominant,
    /// exactly `columns` for band.
    pub controls: Vec<String>,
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

/// The whole ambilight config (`<data-dir>/ambilight.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub source: SourceKind,
    /// Preview port override; when absent it is read from `<data-dir>/http.port`.
    pub preview_port: Option<u16>,
    /// Frame poll rate (screen-frames source), default 10 Hz.
    #[serde(default = "default_poll_hz")]
    pub poll_hz: f64,
    /// Frame targets to poll (`keys`, `dial`, `key:N`); `camera` is implied for the
    /// camera source.
    #[serde(default = "default_targets")]
    pub targets: Vec<String>,
    #[serde(default = "default_regions")]
    pub regions: Vec<Region>,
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
    #[serde(default)]
    pub camera: CameraCfg,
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

/// The salon-deck default: whole keys panel → base LED (dominant colour), left/right
/// halves → knob LEDs (band of 2), plus the two screen backlight paths.
fn default_regions() -> Vec<Region> {
    vec![
        Region {
            frame: "keys".into(),
            rect: [0.0, 0.0, 1.0, 1.0],
            mode: RegionMode::Dominant,
            columns: 1,
            brightness: Brightness::Luminance,
            controls: vec!["/controls/base/led".into()],
        },
        Region {
            frame: "keys".into(),
            rect: [0.0, 0.0, 1.0, 1.0],
            mode: RegionMode::Band,
            columns: 2,
            brightness: Brightness::Peak,
            controls: vec![
                "/controls/knobs/0/led".into(),
                "/controls/knobs/1/led".into(),
            ],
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
            regions: default_regions(),
            smoothing_alpha: default_alpha(),
            jump_threshold: default_jump(),
            change_threshold: default_change(),
            min_led_brightness: default_min_led(),
            min_screen_brightness: default_min_screen(),
            screen_backlight_paths: default_backlight_paths(),
            writer_hz: default_writer_hz(),
            max_sets_per_frame: default_max_sets(),
            camera: CameraCfg::default(),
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
        for t in &self.targets {
            if !valid_frame_target(t) {
                return Err(format!("bad frame target {t:?} (keys | dial | key:0-14)"));
            }
        }
        if self.regions.is_empty() {
            return Err("regions must not be empty".into());
        }
        for (i, r) in self.regions.iter().enumerate() {
            if r.frame != "camera" && !valid_frame_target(&r.frame) {
                return Err(format!(
                    "region {i}: bad frame {:?} (keys | dial | key:0-14 | camera)",
                    r.frame
                ));
            }
            for v in r.rect {
                if !(0.0..=1.0).contains(&v) {
                    return Err(format!(
                        "region {i}: rect values must be 0..1, got {:?}",
                        r.rect
                    ));
                }
            }
            if r.rect[0] + r.rect[2] > 1.0 + 1e-9 || r.rect[1] + r.rect[3] > 1.0 + 1e-9 {
                return Err(format!("region {i}: rect exceeds the frame: {:?}", r.rect));
            }
            let want = match r.mode {
                RegionMode::Band => r.columns.max(1),
                _ => 1,
            };
            if r.controls.len() != want {
                return Err(format!(
                    "region {i}: mode {:?} needs {} control(s), got {}",
                    r.mode,
                    want,
                    r.controls.len()
                ));
            }
            for c in &r.controls {
                if !is_led_path(c) {
                    return Err(format!(
                        "region {i}: control {c:?} is not an LED path \
                         (/controls/base/led or /controls/{{knobs,faders,rollers}}/<n>/led)"
                    ));
                }
                if let Some(hex) = c.strip_prefix("#") {
                    if parse_hex(&format!("#{hex}")).is_none() {
                        return Err(format!("region {i}: bad colour {c:?}"));
                    }
                }
            }
            if r.mode == RegionMode::Band && r.columns == 0 {
                return Err(format!("region {i}: band needs columns >= 1"));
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

/// S6 frame-target vocabulary (`keys` | `dial` | `key:<0-14>`).
pub fn valid_frame_target(t: &str) -> bool {
    match t {
        "keys" | "dial" => true,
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
    fn config_rejects_non_led_controls() {
        let mut cfg = Config::default();
        cfg.regions[0].controls = vec!["/controls/keys/0/image".into()];
        assert!(cfg.validate().is_err());
        cfg.regions[0].controls = vec!["/settings/x".into()];
        assert!(cfg.validate().is_err());
        cfg = Config {
            screen_backlight_paths: vec!["/controls/base/led".into()],
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
        let mut cfg = Config::default();
        cfg.regions[1].controls = vec!["/controls/knobs/0/led".into()]; // band of 2 needs 2
        assert!(cfg.validate().is_err());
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
        assert_eq!(cfg.regions.len(), 1);
        assert_eq!(cfg.regions[0].columns, 3);
        // missing file -> defaults
        let cfg2 = Config::load(&dir.path().join("nope.json")).unwrap();
        assert_eq!(cfg2.source, SourceKind::ScreenFrames);
    }
}
