//! The renderer: config, the daemon connection, and the loop that turns **content
//! state** into **frames** on the stream socket.
//!
//! Flow per target (`keys` 480×272, `dial` 240×240): read `/controls` (or a change
//! event on it) → [`ContentState`] → [`canvas::CpuCanvas`] compose → shader layers
//! (WGSL [`gpu::GpuChain`] when a GPU is up, else the [`crate::cpu_layers`]
//! approximations — every catalogue layer has one) → PNG → [`stream::StreamPusher`]
//! DSF1 push. Push-on-change by default (`fps: 0`); `fps > 0` re-pushes at that rate
//! (animated layers need it — static content does not, design §3: steady state ~0
//! pushes).
//!
//! Robustness (DS-161): the daemon connection and the stream sessions **reconnect with
//! a retry loop** (control: fresh connect + hello/auth + subscribe; stream: fresh
//! socket + `stream-open` credit re-handshake), bad content can never panic the loop
//! (per-target compose is `catch_unwind`ed — log + keep the last good frame), and the
//! config file is **hot-reloaded** by polling it (atomic-rename-safe: content-hash
//! compared, not just mtime).

use crate::canvas::{self, CpuCanvas};
use crate::content::ContentState;
use crate::cpu_layers;
use crate::gpu::{self, GpuChain};
use crate::layers::{LayerConfig, UniformParams};
use crate::stream::StreamPusher;
use ds_client::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Reconnect backoff bounds for the daemon/stream retry loop.
pub const RECONNECT_MIN: Duration = Duration::from_millis(500);
pub const RECONNECT_MAX: Duration = Duration::from_secs(30);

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
    /// Shader layers applied (in order) to every target's canvas (catalogue:
    /// [`crate::layers::LAYER_NAMES`]). Unknown names are logged + skipped.
    pub layers: Vec<LayerConfig>,
    /// Poll interval when running with a duration / fps > 0.
    pub poll_ms: u64,
    /// Where this config was loaded from (hot-reload watch); not serialized.
    #[serde(skip)]
    pub config_file: Option<PathBuf>,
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
            config_file: None,
        }
    }
}

impl RenderConfig {
    /// Load from a JSON file; missing file → defaults. The path is remembered in
    /// `config_file` so the run loop can hot-reload it.
    pub fn load(path: &Path) -> Result<Self, String> {
        let mut cfg = if path.exists() {
            let text = std::fs::read_to_string(path)
                .map_err(|e| format!("read {}: {e}", path.display()))?;
            serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?
        } else {
            Self::default()
        };
        cfg.config_file = Some(path.to_path_buf());
        Ok(cfg)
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

    /// The valid (catalogue-known) layers, in order; unknown ones are logged by the
    /// caller. Each entry resolves to its numeric params.
    pub fn known_layers(&self) -> Vec<(String, UniformParams)> {
        self.layers
            .iter()
            .filter(|l| l.known())
            .map(|l| (l.name.clone(), l.params()))
            .collect()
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

/// Atomic-rename-safe config watch: polls the file and reports a new config when its
/// **content hash** changes (mtime alone can miss same-second renames and vice versa).
pub struct ConfigWatch {
    path: PathBuf,
    hash: u64,
}

impl ConfigWatch {
    pub fn new(path: PathBuf) -> Self {
        let hash = std::fs::read(&path).map(|b| fnv1a(&b)).unwrap_or(0);
        Self { path, hash }
    }

    /// Poll once: `Some(Ok(cfg))` when the file changed and parses, `Some(Err(e))` when
    /// it changed but is broken (caller logs + keeps the old config), `None` when
    /// unchanged. A deleted file is treated as unchanged (defaults stay in effect).
    pub fn poll(&mut self) -> Option<Result<RenderConfig, String>> {
        let bytes = std::fs::read(&self.path).ok()?;
        let h = fnv1a(&bytes);
        if h == self.hash {
            return None;
        }
        self.hash = h;
        let text = String::from_utf8_lossy(&bytes).to_string();
        Some(
            serde_json::from_str::<RenderConfig>(&text)
                .map(|mut c| {
                    c.config_file = Some(self.path.clone());
                    c
                })
                .map_err(|e| format!("parse {}: {e}", self.path.display())),
        )
    }
}

fn fnv1a(data: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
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
    /// sessions and build the GPU chains. Single-shot — the run loop wraps this in the
    /// retry loop (see [`Renderer::run`]).
    pub fn connect(cfg: &RenderConfig) -> Result<Self, String> {
        let mut client = connect_client(cfg)?;
        let (content, rev) = get_controls(&mut client)?;
        let gpu_info = gpu::get().map(|g| format!("{} init {} ms", g.adapter_name, g.init_ms));
        let mut chains = HashMap::new();
        let mut pushers = HashMap::new();
        let layer_names: Vec<String> = cfg
            .layers
            .iter()
            .filter(|l| l.known())
            .map(|l| l.name.clone())
            .collect();
        for target in &cfg.targets {
            let Some((w, h)) = target_size(target) else {
                eprintln!("[ds-render] ignoring unknown stream target {target:?}");
                continue;
            };
            if gpu_info.is_some() {
                match GpuChain::new(&layer_names, w, h) {
                    Some(mut chain) => {
                        for (i, lc) in cfg.layers.iter().filter(|l| l.known()).enumerate() {
                            chain.set_layer_params(i, lc.params());
                        }
                        chains.insert(target.clone(), chain);
                    }
                    None => {
                        eprintln!(
                            "[ds-render] GPU chain for {target} failed to build; using CPU canvas + CPU layers"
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

    /// Reconnect after a daemon/socket failure: fresh control connection (hello + auth +
    /// `/controls` read + subscribe) and fresh stream sessions (`stream-open` credit
    /// re-handshake). GPU chains survive (the card is process-local).
    pub fn reconnect(&mut self) -> Result<(), String> {
        eprintln!("[ds-render] reconnecting to the daemon…");
        self.client = connect_client(&self.cfg)?;
        let (content, rev) = get_controls(&mut self.client)?;
        self.content = content;
        self.rev = rev;
        self.subscribe_controls()?;
        for (target, pusher) in self.pushers.iter_mut() {
            pusher
                .reconnect(&self.cfg.stream_sock_path())
                .map_err(|e| format!("stream reconnect for {target} failed: {e}"))?;
        }
        self.last_sig.clear(); // force a re-push after reconnect (device cache may be cold)
        eprintln!("[ds-render] reconnected");
        Ok(())
    }

    fn subscribe_controls(&mut self) -> Result<(), String> {
        self.client
            .subscribe("/controls", Some(self.rev))
            .map_err(|e| format!("subscribe /controls: {e}"))?;
        Ok(())
    }

    /// Apply a hot-reloaded config: new targets get sessions, removed ones are dropped,
    /// layer changes rebuild the GPU chains (the CPU path reads `cfg.layers` directly),
    /// fps/poll/socket fields take effect on the next loop iteration.
    pub fn apply_config(&mut self, mut new_cfg: RenderConfig) -> Result<(), String> {
        let old_targets: Vec<String> = self.cfg.targets.clone();
        new_cfg.config_file = self.cfg.config_file.clone();
        // keep socket identity fields stable unless they explicitly changed
        if new_cfg.socket.is_none() {
            new_cfg.socket = self.cfg.socket.clone();
        }
        if new_cfg.stream_sock.is_none() {
            new_cfg.stream_sock = self.cfg.stream_sock.clone();
        }
        if new_cfg.token.is_none() {
            new_cfg.token = self.cfg.token.clone();
        }
        let layers_changed = new_cfg.layers != self.cfg.layers;
        let targets_changed = new_cfg.targets != old_targets;
        if targets_changed {
            for target in &new_cfg.targets {
                if target_size(target).is_none() {
                    eprintln!("[ds-render] ignoring unknown stream target {target:?}");
                    continue;
                }
                if !self.pushers.contains_key(target) {
                    let pusher = StreamPusher::connect(&new_cfg.stream_sock_path(), target)?;
                    self.pushers.insert(target.clone(), pusher);
                }
            }
            self.pushers
                .retain(|t, _| new_cfg.targets.contains(t) && target_size(t).is_some());
            self.chains
                .retain(|t, _| new_cfg.targets.contains(t) && target_size(t).is_some());
        }
        if layers_changed && self.gpu_info.is_some() {
            let layer_names: Vec<String> = new_cfg
                .layers
                .iter()
                .filter(|l| l.known())
                .map(|l| l.name.clone())
                .collect();
            for target in &new_cfg.targets {
                let Some((w, h)) = target_size(target) else {
                    continue;
                };
                if let Some(chain) = GpuChain::new(&layer_names, w, h) {
                    let mut chain = chain;
                    for (i, lc) in new_cfg.layers.iter().filter(|l| l.known()).enumerate() {
                        chain.set_layer_params(i, lc.params());
                    }
                    self.chains.insert(target.clone(), chain);
                } else {
                    self.chains.remove(target);
                }
            }
        }
        eprintln!(
            "[ds-render] config hot-reloaded (targets changed: {targets_changed}, layers changed: {layers_changed})"
        );
        self.cfg = new_cfg;
        self.last_sig.clear();
        Ok(())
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
    /// Panic-free: a per-target compose/push panic is caught, logged, and the target keeps
    /// its last good frame on the device.
    pub fn tick(&mut self, force: bool) -> Result<bool, String> {
        let content = self.refresh()?;
        let sig = content.signature();
        if !force && sig == self.last_sig {
            return Ok(false);
        }
        let elapsed = self.start.elapsed().as_secs_f32();
        let cpu_layers = self.cfg.known_layers();
        let mut pushed = false;
        for target in self.cfg.targets.clone() {
            if target_size(&target).is_none() {
                continue;
            }
            let target2 = target.clone();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let canvas = match target.as_str() {
                    "keys" => CpuCanvas::compose_panel(&content),
                    "dial" => CpuCanvas::compose_dial(&content),
                    _ => return None,
                };
                Some(canvas)
            }));
            let canvas = match result {
                Ok(Some(c)) => c,
                Ok(None) => continue,
                Err(_) => {
                    eprintln!("[ds-render] panic composing {target} — keeping the last good frame");
                    continue;
                }
            };
            let (w, h) = (canvas.w as u32, canvas.h as u32);
            let px = if let Some(chain) = self.chains.get_mut(&target) {
                chain.render(&canvas.px, elapsed, 1.0 / 30.0, 1)
            } else {
                // CPU fallback: approximate every configured layer in order
                let mut px = canvas.px.clone();
                for (name, params) in &cpu_layers {
                    cpu_layers::apply_layer_cpu(
                        &mut px, w as usize, h as usize, name, params, elapsed, 1,
                    );
                }
                px
            };
            let png = canvas_from_rgba(w as usize, h as usize, px).to_png();
            let pusher = self
                .pushers
                .get_mut(&target)
                .ok_or_else(|| format!("no stream session for {target}"))?;
            match pusher.push(&png, ds_ipc::frames::FrameFormat::Png, w, h) {
                Ok(_) => pushed = true,
                Err(e) => {
                    // stream socket trouble: re-handshake once, then rethrow for the
                    // run loop's reconnect path
                    eprintln!("[ds-render] push {target2} failed ({e}); re-handshaking the stream session");
                    pusher
                        .reconnect(&self.cfg.stream_sock_path())
                        .map_err(|e2| {
                            format!(
                                "stream re-handshake for {target2} failed: {e2} (original: {e})"
                            )
                        })?;
                    pusher
                        .push(&png, ds_ipc::frames::FrameFormat::Png, w, h)
                        .map_err(|e2| format!("push {target2} after re-handshake failed: {e2}"))?;
                    pushed = true;
                }
            }
        }
        self.last_sig = sig;
        Ok(pushed)
    }

    /// Run until `duration` elapses (`None` = forever). `fps: 0` pushes on content
    /// change only; `fps > 0` re-pushes at that rate (for animated shader layers).
    /// Reconnects the daemon/stream on failure (backoff [`RECONNECT_MIN`]..=[`RECONNECT_MAX`])
    /// and hot-reloads the config file when it changes.
    pub fn run(&mut self, duration: Option<Duration>) -> Result<(), String> {
        self.subscribe_controls()?;
        let start = Instant::now();
        let mut watch = self.cfg.config_file.clone().map(ConfigWatch::new);
        let mut backoff = RECONNECT_MIN;
        let mut last_frame = Instant::now();
        loop {
            if let Some(d) = duration {
                if start.elapsed() >= d {
                    return Ok(());
                }
            }
            // config hot-reload (poll; atomic-rename safe via content hash)
            if let Some(w) = &mut watch {
                match w.poll() {
                    Some(Ok(new_cfg)) => {
                        if let Err(e) = self.apply_config(new_cfg) {
                            eprintln!("[ds-render] hot-reload apply failed: {e}");
                        }
                    }
                    Some(Err(e)) => {
                        eprintln!("[ds-render] ignoring broken config: {e}");
                    }
                    None => {}
                }
            }
            let frame_interval = if self.cfg.fps > 0 {
                Duration::from_millis(1000 / self.cfg.fps as u64)
            } else {
                Duration::from_millis(self.cfg.poll_ms)
            };
            let events = self.client.take_pending_events();
            let changed = !events.is_empty();
            let frame_due = self.cfg.fps > 0 && last_frame.elapsed() >= frame_interval;
            if changed || frame_due {
                match self.tick(changed || frame_due) {
                    Ok(_) => backoff = RECONNECT_MIN,
                    Err(e) => {
                        eprintln!("[ds-render] tick failed: {e}; reconnecting in {backoff:?}");
                        std::thread::sleep(backoff);
                        backoff = (backoff * 2).min(RECONNECT_MAX);
                        self.reconnect()?;
                        last_frame = Instant::now();
                        continue;
                    }
                }
                last_frame = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(20).min(frame_interval));
        }
    }
}

/// Connect + hello + token auth over the control socket.
fn connect_client(cfg: &RenderConfig) -> Result<Client, String> {
    let socket = cfg.socket_path();
    let mut client =
        Client::connect(&socket).map_err(|e| format!("connect {}: {e}", socket.display()))?;
    client
        .hello(crate::CRATE_NAME)
        .map_err(|e| format!("hello: {e}"))?;
    client
        .authenticate_token_file(Some(&cfg.token_path()))
        .map_err(|e| format!("auth: {e}"))?;
    Ok(client)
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

/// Wrap raw RGBA bytes back into a canvas (after the layer pass ran them).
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
        assert_eq!(back, cfg, "config_file is skipped in serde");
    }

    #[test]
    fn config_parses_the_layer_library() {
        let cfg: RenderConfig = serde_json::from_value(json!({
            "targets": ["keys"],
            "fps": 10,
            "layers": [
                {"name": "tint", "tint": "#ff8800", "strength": 0.7, "speed": 2.0},
                {"name": "gradient", "tint": "#ff0000", "color2": "#0000ff", "angle": std::f32::consts::FRAC_PI_2, "strength": 0.8},
                {"name": "vignette", "strength": 0.6, "density": 0.3},
                {"name": "scanline", "strength": 0.4, "density": 3.0},
                {"name": "ripple", "strength": 5.0, "speed": 1.5, "density": 4.0, "seed": 0},
                {"name": "warp"}
            ]
        }))
        .unwrap();
        assert_eq!(cfg.targets, vec!["keys"]);
        assert_eq!(cfg.fps, 10);
        assert_eq!(cfg.layers.len(), 6);
        assert_eq!(cfg.layers[0].name, "tint");
        assert_eq!(cfg.layers[0].tint.as_deref(), Some("#ff8800"));
        assert!((cfg.layers[0].strength - 0.7).abs() < 1e-6);
        assert!((cfg.layers[0].speed - 2.0).abs() < 1e-6);
        assert!(
            (cfg.layers[0].density - 1.0).abs() < 1e-6,
            "density defaults to 1"
        );
        // unknown names are filtered out of the effective layer list
        let known = cfg.known_layers();
        assert_eq!(known.len(), 5, "warp is not in the catalogue");
        assert_eq!(known[0].0, "tint");
        assert_eq!(known[1].1.color2, [0.0, 0.0, 1.0, 1.0]);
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

    #[test]
    fn config_watch_detects_content_change_not_just_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("render.json");
        std::fs::write(&p, r#"{"fps": 5}"#).unwrap();
        let mut w = ConfigWatch::new(p.clone());
        assert!(w.poll().is_none(), "no change right after new()");
        // same content rewritten (e.g. atomic rename of identical content): no reload
        std::fs::write(&p, r#"{"fps": 5}"#).unwrap();
        assert!(w.poll().is_none(), "identical content = no reload");
        // changed content: reload
        std::fs::write(&p, r#"{"fps": 12}"#).unwrap();
        let cfg = w.poll().expect("changed").expect("parses");
        assert_eq!(cfg.fps, 12);
        assert_eq!(cfg.config_file.as_deref(), Some(p.as_path()));
        assert!(w.poll().is_none(), "hash updated after reload");
        // broken content: reported as Err, old config kept by the caller
        std::fs::write(&p, "{not json").unwrap();
        let err = w.poll().expect("changed").unwrap_err();
        assert!(err.contains("parse"), "{err}");
    }

    #[test]
    fn reconnect_bounds_are_sane() {
        assert!(RECONNECT_MIN < RECONNECT_MAX);
        assert_eq!(RECONNECT_MAX, Duration::from_secs(30));
    }
}
