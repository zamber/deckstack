//! The pipeline: per tick, sample each frame target once, extract per-region colours
//! (average / dominant / band), smooth them (EMA + jump-snap), derive brightness, and
//! offer one [`FramePlan`] to the [`LedWriter`] (latest-wins). The writer's own drain
//! task turns offers into `set` transactions on the daemon socket.

use crate::color::{band_brightness, screen_brightness, Frame, Rgb, Smoother};
use crate::config::{Brightness, Config, RegionMode, SourceKind};
use crate::source::{Camera, ScreenFrames};
use crate::writer::{FramePlan, LedWriter};
use std::collections::HashMap;
use std::time::Duration;

/// One frame source, either kind.
enum Source {
    Frames(ScreenFrames),
    Camera(Camera),
}

/// The running ambilight pipeline.
pub struct Pipeline {
    cfg: Config,
    source: Source,
    writer: LedWriter,
    /// One smoother per (region index, column).
    smoothers: Vec<Smoother>,
    /// Frames sampled this tick, per target.
    frames: HashMap<String, Frame>,
    /// Ticks completed (stats/logs).
    pub ticks: u64,
    /// Last error (kept, not fatal — the python loop logs and continues).
    pub last_error: Option<String>,
}

impl Pipeline {
    /// Build a pipeline: connect + authenticate the control-plane client, prepare the
    /// source (preview WS for screen-frames; ffmpeg is spawned lazily on first sample).
    pub fn new(
        cfg: Config,
        socket: &std::path::Path,
        token_file: &std::path::Path,
    ) -> Result<Self, String> {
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
        );
        let source = match cfg.source {
            SourceKind::ScreenFrames => {
                let port = cfg.preview_port.ok_or("preview_port not set")?;
                let token = std::fs::read_to_string(token_file)
                    .map_err(|e| format!("cannot read token file: {e}"))?;
                Source::Frames(ScreenFrames::new(port, token.trim().to_string()))
            }
            SourceKind::Camera => Source::Camera(Camera::new(cfg.camera.clone())),
        };
        let smoothers = cfg
            .regions
            .iter()
            .map(|_| Smoother::new(cfg.smoothing_alpha, cfg.jump_threshold))
            .collect();
        Ok(Self {
            cfg,
            source,
            writer,
            smoothers,
            frames: HashMap::new(),
            ticks: 0,
            last_error: None,
        })
    }

    /// The writer handle (to spawn the drain loop or drain manually in tests).
    pub fn writer(&self) -> LedWriter {
        self.writer.clone()
    }

    async fn sample_target(&mut self, target: &str) -> Option<Frame> {
        match &mut self.source {
            Source::Frames(s) => s.sample(target).await,
            Source::Camera(c) => c.sample().await,
        }
    }

    /// One pipeline tick: sample every distinct frame target, compute region colours,
    /// smooth, offer to the writer. Returns the offered plan (for tests/logs).
    pub async fn tick_once(&mut self) -> Result<FramePlan, String> {
        self.frames.clear();
        // sample each distinct frame once
        let targets: Vec<String> = self
            .cfg
            .regions
            .iter()
            .map(|r| r.frame.clone())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        for t in targets {
            match self.sample_target(&t).await {
                Some(f) => {
                    self.frames.insert(t, f);
                }
                None => {
                    self.last_error = Some(format!("no frame for target {t}"));
                }
            }
        }
        let mut leds: Vec<(String, Rgb, u8)> = Vec::new();
        let mut primary_bri: Option<u8> = None;
        for (i, region) in self.cfg.regions.iter().enumerate() {
            let Some(frame) = self.frames.get(&region.frame) else {
                continue;
            };
            let colors: Vec<Rgb> = match region.mode {
                RegionMode::Average => vec![frame.region_average(region.rect)],
                RegionMode::Dominant => vec![frame.region_dominant(region.rect).0],
                RegionMode::Band => frame.region_band(region.rect, region.columns),
            };
            let smoothed = self.smoothers[i].sample(colors);
            let bri = match region.brightness {
                Brightness::Peak => band_brightness(&smoothed),
                Brightness::Luminance => {
                    let (_, lum) = frame.region_dominant(region.rect);
                    screen_brightness(lum)
                }
            };
            if primary_bri.is_none() {
                primary_bri = Some(bri);
            }
            for (control, color) in region.controls.iter().zip(smoothed.iter()) {
                leds.push((control.clone(), *color, bri));
            }
        }
        let plan = FramePlan {
            leds,
            screen_brightness: primary_bri.unwrap_or(self.cfg.min_screen_brightness),
        };
        self.ticks += 1;
        self.writer.offer(plan.clone());
        Ok(plan)
    }

    /// The run loop: tick at `poll_hz` forever (or until the runtime stops). The
    /// writer's drain task must be spawned separately (`writer().run_drain_loop`).
    pub async fn run(mut self) -> Result<(), String> {
        let period = Duration::from_secs_f64(1.0 / self.cfg.poll_hz.max(0.1));
        let mut interval = tokio::time::interval(period);
        loop {
            interval.tick().await;
            match self.tick_once().await {
                Ok(_) => self.last_error = None,
                Err(e) => self.last_error = Some(e),
            }
        }
    }
}
