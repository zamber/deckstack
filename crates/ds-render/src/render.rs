//! The renderer: config, the daemon connection, and the loop that turns **content
//! state** into **frames** on the stream socket.
//!
//! Flow per target (`keys` 480×272, `dial` 240×240): read `/controls` (or a change
//! event on it) → [`ContentState`] → [`canvas::CpuCanvas`] compose → optional
//! [`gpu::GpuChain`] shader layers → PNG → [`stream::StreamPusher`] DSF1 push.
//! Push-on-change by default (`fps: 0`); `fps > 0` re-pushes at that rate (animated
//! shader layers need it — static content does not, design §3: steady state ~0 pushes).

use crate::canvas::{self, CpuCanvas};
use crate::content::{parse_hex, ContentState};
use crate::gpu::{self, GpuChain};
use crate::stream::StreamPusher;
use ds_client::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// One shader layer entry in the config file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LayerConfig {
    /// Catalogue name: `passthrough` | `tint` (`crate::layers::layer_wgsl`).
    pub name: String,
    /// Tint colour as `#rrggbb` (alpha fixed at 1) for the `tint` layer.
    pub tint: Option<String>,
    /// Effect strength 0..1.
    pub strength: f32,
    /// Animation speed multiplier.
    pub speed: f32,
    /// Pattern density multiplier.
    pub density: f32,
}

impl Default for LayerConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            tint: None,
            strength: 0.5,
            speed: 1.0,
            density: 1.0,
        }
    }
}

/// The render config (`render.json` in the data dir; CLI flags override).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RenderConfig {
    /// Control socket (default: `ds_ipc::paths::default_socket_path()`).
    pub socket: Option<PathBuf>,
    /// Stream socket (default: `stream.sock` next to the control socket).
    pub stream_sock: Option<PathBuf>,
    /// Token file (default: `token` next to the control socket).
    pub token: Option<PathBuf>,
    /// Stream targets to render: `keys`, `dial` (others are ignored with a warning).
    pub targets: Vec<String>,
    /// Re-push rate; `0` = push on content change only.
    pub fps: u32,
    /// Shader layers applied (in order) to every target's canvas.
    pub layers: Vec<LayerConfig>,
    /// Poll interval when running with a duration / fps > 0.
    pub poll_ms: u64,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            socket: None,
            stream_sock: None,
            token: None,
            targets: vec!["keys".to_string(), "dial".to_string()],
            fps: 0,
            layers: Vec::new(),
            poll_ms: 100,
        }
    }
}

impl RenderConfig {
    /// Load from a JSON file; missing file → defaults.
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))
    }

    /// Resolve the control socket (config → default path).
    pub fn socket_path(&self) -> PathBuf {
        self.socket
            .clone()
            .unwrap_or_else(ds_ipc::paths::default_socket_path)
    }

    /// Resolve the stream socket (config → `<socket dir>/stream.sock`).
    pub fn stream_sock_path(&self) -> PathBuf {
        self.stream_sock.clone().unwrap_or_else(|| {
            self.socket_path()
                .parent()
                .map(|d| d.join("stream.sock"))
                .unwrap_or_else(|| PathBuf::from("stream.sock"))
        })
    }

    /// Resolve the token file (config → `<socket dir>/token`).
    pub fn token_path(&self) -> PathBuf {
        self.token.clone().unwrap_or_else(|| {
            self.socket_path()
                .parent()
                .map(|d| d.join("token"))
                .unwrap_or_else(|| PathBuf::from("token"))
        })
    }
}

/// Canvas size per stream target (the daemon's panel/dial geometry).
pub fn target_size(target: &str) -> Option<(u32, u32)> {
    match target {
        "keys" => Some((canvas::PANEL_W as u32, canvas::PANEL_H as u32)),
        "dial" => Some((canvas::DIAL_SIZE as u32, canvas::DIAL_SIZE as u32)),
        _ => None,
    }
}

/// The live renderer: one daemon control connection + one stream session per target +
/// one optional GPU chain per target.
pub struct Renderer {
    cfg: RenderConfig,
    client: Client,
    content: ContentState,
    rev: u64,
    chains: HashMap<String, GpuChain>,
    pushers: HashMap<String, StreamPusher>,
    /// `Some("<adapter> (<backend>) init <ms>ms")` when the GPU path is active.
    pub gpu_info: Option<String>,
    last_sig: String,
    start: Instant,
}

impl Renderer {
    /// Connect to the daemon (hello + token auth), read `/controls`, open the stream
    /// sessions and build the GPU chains.
    pub fn connect(cfg: &RenderConfig) -> Result<Self, String> {
        let socket = cfg.socket_path();
        let mut client =
            Client::connect(&socket).map_err(|e| format!("connect {}: {e}", socket.display()))?;
        client
            .hello(crate::CRATE_NAME)
            .map_err(|e| format!("hello: {e}"))?;
        client
            .authenticate_token_file(Some(&cfg.token_path()))
            .map_err(|e| format!("auth: {e}"))?;
        let (content, rev) = get_controls(&mut client)?;
        let gpu_info = gpu::get().map(|g| format!("{} init {} ms", g.adapter_name, g.init_ms));
        let layer_names: Vec<String> = cfg.layers.iter().map(|l| l.name.clone()).collect();
        let mut chains = HashMap::new();
        let mut pushers = HashMap::new();
        for target in &cfg.targets {
            let Some((w, h)) = target_size(target) else {
                eprintln!("[ds-render] ignoring unknown stream target {target:?}");
                continue;
            };
            if gpu_info.is_some() {
                match GpuChain::new(&layer_names, w, h) {
                    Some(mut chain) => {
                        for (i, lc) in cfg.layers.iter().enumerate() {
                            let tint = lc
                                .tint
                                .as_deref()
                                .and_then(parse_hex)
                                .map(|rgb| {
                                    [
                                        rgb[0] as f32 / 255.0,
                                        rgb[1] as f32 / 255.0,
                                        rgb[2] as f32 / 255.0,
                                        1.0,
                                    ]
                                })
                                .unwrap_or([1.0, 1.0, 1.0, 1.0]);
                            chain.set_layer_params(i, tint, lc.strength, lc.speed, lc.density);
                        }
                        chains.insert(target.clone(), chain);
                    }
                    None => {
                        eprintln!(
                            "[ds-render] GPU chain for {target} failed to build; using CPU canvas"
                        );
                    }
                }
            }
            let pusher = StreamPusher::connect(&cfg.stream_sock_path(), target)?;
            pushers.insert(target.clone(), pusher);
        }
        Ok(Self {
            cfg: cfg.clone(),
            client,
            content,
            rev,
            chains,
            pushers,
            gpu_info,
            last_sig: String::new(),
            start: Instant::now(),
        })
    }

    pub fn config(&self) -> &RenderConfig {
        &self.cfg
    }

    pub fn content(&self) -> &ContentState {
        &self.content
    }

    /// Re-read `/controls` and update the cached content; returns the new state.
    pub fn refresh(&mut self) -> Result<ContentState, String> {
        let (content, rev) = get_controls(&mut self.client)?;
        self.content = content.clone();
        self.rev = rev;
        Ok(content)
    }

    /// Compose + push every target whose content changed since the last push
    /// (or all targets when `force`). Returns `true` when at least one frame was pushed.
    pub fn tick(&mut self, force: bool) -> Result<bool, String> {
        let content = self.refresh()?;
        let sig = content.signature();
        if !force && sig == self.last_sig {
            return Ok(false);
        }
        let elapsed = self.start.elapsed().as_secs_f32();
        let mut pushed = false;
        for target in self.cfg.targets.clone() {
            if target_size(&target).is_none() {
                continue;
            }
            let canvas = match target.as_str() {
                "keys" => CpuCanvas::compose_panel(&content),
                "dial" => CpuCanvas::compose_dial(&content),
                _ => continue,
            };
            let (w, h) = (canvas.w as u32, canvas.h as u32);
            let px = if let Some(chain) = self.chains.get_mut(&target) {
                chain.render(&canvas.px, elapsed, 1.0 / 30.0, 1)
            } else {
                canvas.px.clone()
            };
            let png = canvas_from_rgba(w as usize, h as usize, px).to_png();
            let pusher = self
                .pushers
                .get_mut(&target)
                .ok_or_else(|| format!("no stream session for {target}"))?;
            pusher.push(&png, ds_ipc::frames::FrameFormat::Png, w, h)?;
            pushed = true;
        }
        self.last_sig = sig;
        Ok(pushed)
    }

    /// Run until `duration` elapses (`None` = forever). `fps: 0` pushes on content
    /// change only; `fps > 0` re-pushes at that rate (for animated shader layers).
    pub fn run(&mut self, duration: Option<Duration>) -> Result<(), String> {
        // subscribe once so change events are queued on the control connection
        self.client
            .subscribe("/controls", Some(self.rev))
            .map_err(|e| format!("subscribe /controls: {e}"))?;
        let start = Instant::now();
        let frame_interval = if self.cfg.fps > 0 {
            Duration::from_millis(1000 / self.cfg.fps as u64)
        } else {
            Duration::from_millis(self.cfg.poll_ms)
        };
        let mut last_frame = Instant::now();
        loop {
            if let Some(d) = duration {
                if start.elapsed() >= d {
                    return Ok(());
                }
            }
            // drain change events (non-blocking); any event → re-read the subtree
            let events = self.client.take_pending_events();
            let changed = !events.is_empty();
            let frame_due = self.cfg.fps > 0 && last_frame.elapsed() >= frame_interval;
            if changed || frame_due {
                self.tick(changed || frame_due)?;
                last_frame = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(20).min(frame_interval));
        }
    }
}

/// Read `/controls` over the control plane; returns (content, rev).
fn get_controls(client: &mut Client) -> Result<(ContentState, u64), String> {
    let resp = client
        .get("/controls", None)
        .map_err(|e| format!("get /controls: {e}"))?;
    let result = resp
        .get("result")
        .ok_or_else(|| format!("get /controls: no result in {resp}"))?;
    let value = result
        .get("value")
        .ok_or_else(|| format!("get /controls: no value in {resp}"))?;
    let rev = result.get("rev").and_then(Value::as_u64).unwrap_or(0);
    Ok((ContentState::from_controls(value), rev))
}

/// Wrap raw RGBA bytes back into a canvas (after the GPU chain ran them).
fn canvas_from_rgba(w: usize, h: usize, px: Vec<u8>) -> CpuCanvas {
    CpuCanvas { w, h, px }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn config_defaults_and_roundtrip() {
        let cfg = RenderConfig::default();
        assert_eq!(cfg.targets, vec!["keys", "dial"]);
        assert_eq!(cfg.fps, 0);
        assert!(cfg.layers.is_empty());
        let text = serde_json::to_string_pretty(&cfg).unwrap();
        let back: RenderConfig = serde_json::from_str(&text).unwrap();
        assert_eq!(back, cfg);
    }

    #[test]
    fn config_parses_layers() {
        let cfg: RenderConfig = serde_json::from_value(json!({
            "targets": ["keys"],
            "fps": 10,
            "layers": [{"name": "tint", "tint": "#ff8800", "strength": 0.7, "speed": 2.0}]
        }))
        .unwrap();
        assert_eq!(cfg.targets, vec!["keys"]);
        assert_eq!(cfg.fps, 10);
        assert_eq!(cfg.layers.len(), 1);
        assert_eq!(cfg.layers[0].name, "tint");
        assert_eq!(cfg.layers[0].tint.as_deref(), Some("#ff8800"));
        assert!((cfg.layers[0].strength - 0.7).abs() < 1e-6);
        assert!((cfg.layers[0].speed - 2.0).abs() < 1e-6);
        assert!(
            (cfg.layers[0].density - 1.0).abs() < 1e-6,
            "density defaults to 1"
        );
    }

    #[test]
    fn target_sizes_match_the_daemon_geometry() {
        assert_eq!(target_size("keys"), Some((480, 272)));
        assert_eq!(target_size("dial"), Some((240, 240)));
        assert_eq!(target_size("key:3"), None);
    }

    #[test]
    fn stream_sock_defaults_next_to_the_control_socket() {
        let cfg: RenderConfig =
            serde_json::from_value(json!({"socket": "/run/deckstack/daemon.sock"})).unwrap();
        assert_eq!(
            cfg.stream_sock_path(),
            PathBuf::from("/run/deckstack/stream.sock")
        );
        assert_eq!(cfg.token_path(), PathBuf::from("/run/deckstack/token"));
    }
}
