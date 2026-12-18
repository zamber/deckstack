//! Frame sources. Both produce a decoded [`Frame`] (8-bit RGB) per sample:
//!
//! - [`ScreenFrames`] — the default: the daemon's read-only `/preview/ws` `frame` op
//!   (`{"op":"frame","target":"keys"}` → base64 JPEG/PNG), polled per target. The
//!   daemon owns the device; we only read its published frames.
//! - [`Camera`] — `ffmpeg -f v4l2 -i <device> -f rawvideo -pix_fmt rgb24 pipe:1`;
//!   the camera is ours and is released (child killed) on drop/shutdown.

use crate::color::Frame;
use crate::config::CameraCfg;
use crate::ws::{b64_decode, PreviewWs};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

/// Decode wire image bytes (JPEG or PNG — `image::load_from_memory` sniffs) to RGB8.
pub fn decode_wire(bytes: &[u8]) -> Option<Frame> {
    let img = image::load_from_memory(bytes).ok()?.to_rgb8();
    Some(Frame {
        w: img.width(),
        h: img.height(),
        rgb: img.into_raw(),
    })
}

/// Resolve the preview port from `<data-dir>/http.port` (rewritten by the daemon
/// on every restart with a new port). DS-179: the helper re-reads this file on
/// every (re)connect, so a daemon restart that moves the port does not strand it.
pub fn resolve_port_file(path: &Path) -> Option<u16> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// The screen-frames source: one `/preview/ws` connection, `frame` op per target.
pub struct ScreenFrames {
    port: u16,
    /// When set (config `preview_port: null`), the port is re-read from this file
    /// on every (re)connect — the daemon republishes it on restart (DS-179).
    port_file: Option<PathBuf>,
    token: String,
    ws: Option<PreviewWs>,
    next_id: u64,
    /// Last decoded frame per target (cache so several regions share one poll).
    pub cache: HashMap<String, Frame>,
}

impl ScreenFrames {
    pub fn new(port: u16, token: String, port_file: Option<PathBuf>) -> Self {
        Self {
            port,
            port_file,
            token,
            ws: None,
            next_id: 1,
            cache: HashMap::new(),
        }
    }

    async fn ensure_ws(&mut self) -> std::io::Result<&mut PreviewWs> {
        if self.ws.is_none() {
            // DS-179: a daemon restart republishes http.port with a new port;
            // pick it up instead of dialing the dead one forever
            if let Some(pf) = &self.port_file {
                if let Some(p) = resolve_port_file(pf) {
                    self.port = p;
                }
            }
            self.ws = Some(PreviewWs::connect(self.port, &self.token).await?);
            // hello + snapshot arrive first; drain them
            for _ in 0..2 {
                let _ = self
                    .ws
                    .as_mut()
                    .unwrap()
                    .recv_json(Duration::from_secs(5))
                    .await?;
            }
        }
        Ok(self.ws.as_mut().unwrap())
    }

    /// Poll one target's current frame. `None` when the target has no frame yet
    /// (e.g. the dial on the vdev) or the WS hiccupped (reconnects next call).
    pub async fn sample(&mut self, target: &str) -> Option<Frame> {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({"op": "frame", "target": target, "id": id});
        let ws = match self.ensure_ws().await {
            Ok(ws) => ws,
            Err(_) => {
                self.ws = None;
                return None;
            }
        };
        if ws.send_json(&req).await.is_err() {
            self.ws = None;
            return None;
        }
        loop {
            let msg = match self
                .ws
                .as_mut()
                .unwrap()
                .recv_json(Duration::from_secs(5))
                .await
            {
                Ok(m) => m,
                Err(_) => {
                    self.ws = None;
                    return None;
                }
            };
            if msg.get("op").and_then(Value::as_str) == Some("preview.frame")
                && msg.get("id").and_then(Value::as_u64) == Some(id)
            {
                let data = msg.get("data").and_then(Value::as_str)?;
                let bytes = b64_decode(data)?;
                let frame = decode_wire(&bytes)?;
                self.cache.insert(target.to_string(), frame.clone());
                return Some(frame);
            }
            // events or stale results: keep reading
        }
    }
}

/// The camera source: an ffmpeg subprocess streaming rawvideo rgb24; the child is
/// `kill_on_drop`, so dropping the source releases `/dev/video*`.
pub struct Camera {
    cfg: CameraCfg,
    child: Option<Child>,
    frame_bytes: usize,
    /// Backoff until which a respawn is not attempted.
    retry_at: Option<std::time::Instant>,
}

impl Camera {
    pub fn new(cfg: CameraCfg) -> Self {
        let frame_bytes = (cfg.width as usize) * (cfg.height as usize) * 3;
        Self {
            cfg,
            child: None,
            frame_bytes,
            retry_at: None,
        }
    }

    async fn spawn(&mut self) -> std::io::Result<()> {
        let child = Command::new("ffmpeg")
            .arg("-loglevel")
            .arg("error")
            .arg("-f")
            .arg("v4l2")
            .arg("-input_format")
            .arg("mjpeg")
            .arg("-i")
            .arg(&self.cfg.device)
            .arg("-f")
            .arg("rawvideo")
            .arg("-pix_fmt")
            .arg("rgb24")
            .arg("-s")
            .arg(format!("{}x{}", self.cfg.width, self.cfg.height))
            .arg("-r")
            .arg(self.cfg.fps.to_string())
            .arg("pipe:1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        self.child = Some(child);
        Ok(())
    }

    /// Read one rawvideo frame. `None` on EOF/error (respawn is retried with backoff).
    pub async fn sample(&mut self) -> Option<Frame> {
        if self.child.is_none() {
            if let Some(at) = self.retry_at {
                if std::time::Instant::now() < at {
                    return None;
                }
            }
            if self.spawn().await.is_err() {
                self.retry_at = Some(std::time::Instant::now() + Duration::from_secs(2));
                return None;
            }
        }
        let mut child = self.child.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut buf = vec![0u8; self.frame_bytes];
        let read = tokio::time::timeout(Duration::from_secs(2), stdout.read_exact(&mut buf)).await;
        match read {
            Ok(Ok(_)) => {
                child.stdout = Some(stdout);
                self.child = Some(child);
                Some(Frame {
                    w: self.cfg.width,
                    h: self.cfg.height,
                    rgb: buf,
                })
            }
            _ => {
                // EOF or timeout: ffmpeg died or stalled — drop it (releases the
                // device) and retry later
                let _ = child.kill().await;
                self.retry_at = Some(std::time::Instant::now() + Duration::from_secs(2));
                None
            }
        }
    }
}

/// DS-184/DS-188 screen-capture backend: grab the bottom stripe of the primary
/// monitor / workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScreenBackend {
    /// DS-188: native KWin capture on Wayland via D-Bus
    /// `org.kde.KWin.ScreenShot2.CaptureWorkspace` (raw BGRA into a caller fd).
    KwinScreenshot,
    /// wf-recorder on a non-KDE Wayland session (explicit config only).
    WfRecorder,
    /// ffmpeg -f pipewire (Wayland screen share node).
    Pipewire,
    /// ffmpeg -f x11grab (X11 session, or XWayland with DISPLAY set).
    X11Grab,
    /// ffmpeg -f kmsgrab — explicitly configured last resort only.
    Kmsgrab,
}

impl ScreenBackend {
    /// Config-name (kebab-case) of the backend.
    pub fn name(self) -> &'static str {
        match self {
            ScreenBackend::KwinScreenshot => "kwin-screenshot",
            ScreenBackend::WfRecorder => "wf-recorder",
            ScreenBackend::Pipewire => "pipewire",
            ScreenBackend::X11Grab => "x11grab",
            ScreenBackend::Kmsgrab => "kmsgrab",
        }
    }

    /// Parse an explicit `screen.backend` config value (kmsgrab is ONLY
    /// reachable through this — never auto-detected).
    pub fn from_config(s: &str) -> Option<Self> {
        Some(match s {
            "kwin-screenshot" => ScreenBackend::KwinScreenshot,
            "wf-recorder" => ScreenBackend::WfRecorder,
            "pipewire" => ScreenBackend::Pipewire,
            "x11grab" => ScreenBackend::X11Grab,
            "kmsgrab" => ScreenBackend::Kmsgrab,
            _ => return None,
        })
    }
}

/// DS-191: which `org.kde.KWin.ScreenShot2` capture method the KWin backend
/// calls per sample. On the incident box (KWin build of 2026-12-06)
/// `CaptureWorkspace` returns a complete but 100 % all-zero buffer, while
/// `CaptureActiveScreen` and `CaptureScreen <output>` return real pixels, so
/// the default is `active-screen` (the active output = the monitor the deck
/// sits under). Config key `screen.kwin_method`:
/// `"active-screen"` (default) | `"workspace"` | `"screen:<output-name>"`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum KwinMethod {
    /// `CaptureActiveScreen a{sv}h` — the active output (DS-191 default).
    #[default]
    ActiveScreen,
    /// `CaptureWorkspace a{sv}h` — the whole workspace (all-black on some builds).
    Workspace,
    /// `CaptureScreen sa{sv}h <name>` — one explicit output, e.g. `screen:DP-1`.
    Screen(String),
}

/// Shell single-quote `s` for interpolation into the `sh -c` capture command.
fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

impl KwinMethod {
    /// Parse the config string form. `screen:<name>` needs a non-empty output name.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "active-screen" => Some(Self::ActiveScreen),
            "workspace" => Some(Self::Workspace),
            _ => s
                .strip_prefix("screen:")
                .filter(|n| !n.is_empty())
                .map(|n| Self::Screen(n.to_string())),
        }
    }

    /// The config string form (`--dump-config` shows this).
    pub fn as_str(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::ActiveScreen => "active-screen".into(),
            Self::Workspace => "workspace".into(),
            Self::Screen(name) => format!("screen:{name}").into(),
        }
    }

    /// The busctl method + argument fragment for this capture method — everything
    /// after the interface name in `busctl --user call <owner> /org/kde/KWin/ScreenShot2
    /// org.kde.KWin.ScreenShot2 <HERE>`. All three methods share the same reply
    /// shape (`a{sv}` metadata + the image streamed into the caller's fd 3), so
    /// `parse_shot_reply` is unchanged for all of them.
    pub fn busctl_call(&self) -> String {
        match self {
            // same a{sv}h signature as CaptureWorkspace: options dict + fd
            Self::ActiveScreen => {
                "CaptureActiveScreen a{sv}h 1 include-cursor b false 3".to_string()
            }
            Self::Workspace => "CaptureWorkspace a{sv}h 1 include-cursor b false 3".to_string(),
            // per-output: an extra `s` output-name argument before the dict
            Self::Screen(name) => format!(
                "CaptureScreen sa{{sv}}h {} 1 include-cursor b false 3",
                shell_single_quote(name)
            ),
        }
    }
}

impl serde::Serialize for KwinMethod {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for KwinMethod {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        KwinMethod::parse(&s).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "bad screen.kwin_method {s:?} (want \"active-screen\" | \"workspace\" | \"screen:<output-name>\")"
            ))
        })
    }
}

/// Identity of a probe candidate: a real detected/configured backend, or the
/// `DS_AMBILIGHT_SCREEN_CMD` test hook. Used as the blacklist / log-gate key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackendId {
    Real(ScreenBackend),
    TestHook,
}

impl BackendId {
    pub fn name(self) -> &'static str {
        match self {
            BackendId::Real(b) => b.name(),
            BackendId::TestHook => "test-hook",
        }
    }
}

/// Login session kind, from the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    Wayland,
    X11,
    Other,
}

pub fn session_kind() -> Session {
    match std::env::var("XDG_SESSION_TYPE").as_deref() {
        Ok("wayland") => Session::Wayland,
        Ok("x11") => Session::X11,
        _ => {
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                Session::Wayland
            } else if std::env::var_os("DISPLAY").is_some() {
                Session::X11
            } else {
                Session::Other
            }
        }
    }
}

/// Pure backend detection, DS-188 order: (a) Wayland + KWin -> kwin-screenshot;
/// (b) Wayland otherwise -> ffmpeg pipewire when the demuxer exists; (c) X11
/// session -> ffmpeg x11grab; kmsgrab is never auto-detected (explicit config
/// only). NOTE: no "assume XWayland :0 on Wayland" — x11grab requires a real
/// DISPLAY, because the XWayland root on KDE Wayland is black.
pub fn detect_backend(
    session: Session,
    kwin_running: bool,
    ffmpeg_inputs: &[String],
    has_display: bool,
) -> Option<ScreenBackend> {
    let has = |name: &str| ffmpeg_inputs.iter().any(|f| f == name);
    match session {
        Session::Wayland => {
            if kwin_running {
                return Some(ScreenBackend::KwinScreenshot);
            }
            if has("pipewire") {
                return Some(ScreenBackend::Pipewire);
            }
            if has("x11grab") && has_display {
                return Some(ScreenBackend::X11Grab);
            }
            None
        }
        Session::X11 => {
            if has("x11grab") && has_display {
                Some(ScreenBackend::X11Grab)
            } else {
                None
            }
        }
        Session::Other => None,
    }
}

/// DS-191/DS-194: the full ordered candidate list for (re-)probing, from the same
/// inputs as [`detect_backend`]. DS-194: `kwin_running` (the D-Bus bus-name
/// ownership probe for `org.kde.KWin.ScreenShot2`) is checked FIRST, regardless
/// of `session` — it is the real availability check, and it works even when the
/// systemd user service started without session env (`Session::Other`), so
/// early-boot starts still find KWin capture. The session only gates the
/// REMAINING candidates: Wayland → pipewire (NEVER x11grab — the XWayland root
/// is black), X11 → x11grab with a real DISPLAY. kmsgrab stays
/// explicit-config-only.
pub fn candidate_backends(
    session: Session,
    kwin_running: bool,
    ffmpeg_inputs: &[String],
    has_display: bool,
) -> Vec<ScreenBackend> {
    let has = |name: &str| ffmpeg_inputs.iter().any(|f| f == name);
    let mut v = Vec::new();
    // DS-194: KWin capture availability comes from the user bus, not from
    // session env — push it first for every session (Other included).
    if kwin_running {
        v.push(ScreenBackend::KwinScreenshot);
    }
    match session {
        Session::Wayland => {
            if has("pipewire") {
                v.push(ScreenBackend::Pipewire);
            }
        }
        Session::X11 => {
            if has("x11grab") && has_display {
                v.push(ScreenBackend::X11Grab);
            }
        }
        Session::Other => {}
    }
    v
}

/// DS-191: pure backend blacklist. A backend that fired the black-streak is
/// blacklisted until `now + blacklist_secs`; entries expire and become eligible
/// again. Clock is injected (`now`) so the logic is unit-testable.
#[derive(Debug, Default)]
pub struct Blacklist {
    entries: Vec<(BackendId, std::time::Instant)>,
}

impl Blacklist {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Blacklist `b` for `secs` seconds from `now` (re-adding replaces the old
    /// entry). Returns the expiry instant.
    pub fn add(&mut self, b: BackendId, now: std::time::Instant, secs: u64) -> std::time::Instant {
        let until = now + Duration::from_secs(secs.max(1));
        self.entries.retain(|(e, _)| *e != b);
        self.entries.push((b, until));
        until
    }

    /// True while `b` is blacklisted at `now` (expired entries are not).
    pub fn is_blacklisted(&self, b: BackendId, now: std::time::Instant) -> bool {
        self.entries.iter().any(|(e, u)| *e == b && now < *u)
    }

    /// Drop expired entries; returns how many were dropped.
    pub fn purge_expired(&mut self, now: std::time::Instant) -> usize {
        let before = self.entries.len();
        self.entries.retain(|(_, u)| now < *u);
        before - self.entries.len()
    }

    /// `all` minus the blacklisted entries, order preserved.
    pub fn eligible<I: IntoIterator<Item = BackendId>>(
        &self,
        all: I,
        now: std::time::Instant,
    ) -> Vec<BackendId> {
        all.into_iter()
            .filter(|b| !self.is_blacklisted(*b, now))
            .collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// DS-191 stormguard (DS-163..166): at most one logged emission per `window`
/// per key. Pure struct, clock injected. The streak/state itself is still
/// tracked every frame — only the log line is gated.
pub struct RateGate<K: std::hash::Hash + Eq> {
    window: Duration,
    last: HashMap<K, std::time::Instant>,
}

impl<K: std::hash::Hash + Eq> RateGate<K> {
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            last: HashMap::new(),
        }
    }

    /// True when an emission for `key` at `now` may be logged (and records it).
    pub fn allow(&mut self, key: K, now: std::time::Instant) -> bool {
        if let Some(t) = self.last.get(&key) {
            if now.duration_since(*t) < self.window {
                return false;
            }
        }
        self.last.insert(key, now);
        true
    }
}

/// Resolve the unique bus name that owns the well-known
/// `org.kde.KWin.ScreenShot2` name, from `busctl --user list` output. The
/// well-known `org.kde.KWin` name is owned by kwin_wayland_wrapper, which does
/// NOT export /org/kde/KWin/ScreenShot2 — the object lives on the kwin_wayland
/// unique name (first column of its bus-list line), so we must call that.
pub fn parse_screenshot2_owner(bus_list_text: &str) -> Option<String> {
    for line in bus_list_text.lines() {
        if line.contains("org.kde.KWin.ScreenShot2") {
            // the owner's unique name is the first ":N.MM" token on that line
            if let Some(unique) = line.split_whitespace().find(|t| t.starts_with(':')) {
                return Some(unique.to_string());
            }
        }
    }
    None
}

/// Whether KWin's ScreenShot2 interface is available on the user bus.
pub fn parse_bus_has_kwin(text: &str) -> bool {
    parse_screenshot2_owner(text).is_some()
}

/// Parse `ffmpeg -demuxers` output into the demuxer names. The flags field is a
/// fixed 3-column prefix (`" D "`, `" D d"` for device demuxers), so the name
/// starts at column 4 — whitespace splitting alone reads `d` as the name of
/// device demuxers like x11grab/pipewire/v4l2.
pub fn parse_demuxer_names(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            line.get(4..)
                .and_then(|rest| rest.split_whitespace().next())
                .map(|n| n.to_string())
        })
        .collect()
}

/// Demuxer names this ffmpeg build advertises (one `ffmpeg -demuxers` run).
fn ffmpeg_demuxers() -> Vec<String> {
    let out = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-demuxers"])
        .output();
    match out {
        Ok(o) => parse_demuxer_names(&String::from_utf8_lossy(&o.stdout)),
        Err(_) => Vec::new(),
    }
}

fn screenshot2_owner() -> Option<String> {
    std::process::Command::new("busctl")
        .args(["--user", "list"])
        .output()
        .ok()
        .and_then(|o| parse_screenshot2_owner(&String::from_utf8_lossy(&o.stdout)))
}

/// DS-191: all probe candidates in order. The test hook and an explicit
/// `screen.backend` override each yield exactly one candidate (the override is
/// the only way to select kmsgrab); otherwise the DS-188/DS-191 detection order
/// (`candidate_backends`) applies.
fn candidate_ids(cfg: &crate::config::ScreenCfg) -> Vec<BackendId> {
    if std::env::var_os("DS_AMBILIGHT_SCREEN_CMD").is_some() {
        return vec![BackendId::TestHook];
    }
    if let Some(b) = &cfg.backend {
        return ScreenBackend::from_config(b)
            .map(|b| vec![BackendId::Real(b)])
            .unwrap_or_default();
    }
    candidate_backends(
        session_kind(),
        screenshot2_owner().is_some(),
        &ffmpeg_demuxers(),
        std::env::var_os("DISPLAY").is_some(),
    )
    .into_iter()
    .map(BackendId::Real)
    .collect()
}

/// Parse `wlr-randr --json`: first enabled output with a current mode ->
/// (x, y, w, h).
pub fn parse_wlr_json(text: &str) -> Option<(i64, i64, u32, u32)> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    for o in v.as_array()? {
        if o.get("enabled").and_then(|e| e.as_bool()) != Some(true) {
            continue;
        }
        let cm = o.get("current_mode")?;
        let w = cm.get("width")?.as_u64()? as u32;
        let h = cm.get("height")?.as_u64()? as u32;
        let pos = o.get("position").and_then(|p| p.as_object())?;
        let x = pos.get("x").and_then(|x| x.as_i64()).unwrap_or(0);
        let y = pos.get("y").and_then(|y| y.as_i64()).unwrap_or(0);
        return Some((x, y, w, h));
    }
    None
}

/// Parse `xrandr` output: the primary (else first connected) output line
/// "DP-1 connected primary 3440x1440+0+0 ..." -> (x, y, w, h).
pub fn parse_xrandr(text: &str) -> Option<(i64, i64, u32, u32)> {
    let mut first = None;
    for line in text.lines() {
        if !line.contains(" connected") {
            continue;
        }
        let mut it = line.split_whitespace();
        let _name = it.next()?;
        let _conn = it.next()?;
        let rest: Vec<&str> = it.collect();
        // geometry token: "3440x1440+0+0"
        let geom = rest.iter().find_map(|tok| {
            let mut parts = tok.split('+');
            let wh = parts.next()?;
            let x: i64 = parts.next()?.parse().ok()?;
            let y: i64 = parts.next()?.parse().ok()?;
            let (w, h) = wh.split_once('x')?;
            Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?, x, y))
        });
        if let Some((w, h, x, y)) = geom {
            if rest.contains(&"primary") {
                return Some((x, y, w, h));
            }
            if first.is_none() {
                first = Some((x, y, w, h));
            }
        }
    }
    first
}

/// Primary screen geometry (x, y, w, h): wlr-randr on Wayland, xrandr otherwise.
pub fn screen_geometry() -> Option<(i64, i64, u32, u32)> {
    if session_kind() == Session::Wayland {
        if let Ok(o) = std::process::Command::new("wlr-randr")
            .arg("--json")
            .output()
        {
            if let Some(g) = parse_wlr_json(&String::from_utf8_lossy(&o.stdout)) {
                return Some(g);
            }
        }
    }
    if let Ok(o) = std::process::Command::new("xrandr").output() {
        if let Some(g) = parse_xrandr(&String::from_utf8_lossy(&o.stdout)) {
            return Some(g);
        }
    }
    None
}

/// The ffmpeg crop filter for the bottom `stripe` fraction of the input frame:
/// `crop=iw:ih*stripe:0:ih*(1-stripe)`.
pub fn stripe_crop_filter(stripe: f64) -> String {
    format!("crop=iw:ih*{stripe}:0:ih*(1-{stripe})")
}

/// Stripe pixel geometry: (y0, height) of the bottom stripe in a frame of height h.
pub fn stripe_pixels(h: u32, stripe: f64) -> (u32, u32) {
    let hs = ((h as f64) * stripe).round().max(1.0) as u32;
    (h - hs.min(h), hs.min(h))
}

/// First pipewire node with media.class Video/Source (screen share), from pw-dump.
pub fn parse_pw_dump(text: &str) -> Option<u64> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    for n in v.as_array()? {
        let class = n
            .pointer("/info/media.class")
            .and_then(|c| c.as_str())
            .unwrap_or("");
        if class == "Video/Source" {
            return n.get("id").and_then(|i| i.as_u64());
        }
    }
    None
}

/// The full spawn argv for an ffmpeg-style backend: capture the primary screen
/// and emit the bottom stripe as rawvideo rgb24 on stdout.
pub fn backend_command(
    backend: ScreenBackend,
    geom: (i64, i64, u32, u32),
    stripe: f64,
    fps: u32,
) -> Vec<String> {
    let (x, y, w, h) = geom;
    let _ = (x, y);
    let crop = stripe_crop_filter(stripe);
    let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0".to_string());
    match backend {
        ScreenBackend::X11Grab => vec![
            "ffmpeg".into(),
            "-loglevel".into(),
            "error".into(),
            "-f".into(),
            "x11grab".into(),
            "-framerate".into(),
            fps.to_string(),
            "-video_size".into(),
            format!("{w}x{h}"),
            "-i".into(),
            format!("{display}+{x},{y}"),
            "-vf".into(),
            crop,
            "-f".into(),
            "rawvideo".into(),
            "-pix_fmt".into(),
            "rgb24".into(),
            "pipe:1".into(),
        ],
        ScreenBackend::Pipewire => {
            let node = std::process::Command::new("pw-dump")
                .output()
                .ok()
                .and_then(|o| parse_pw_dump(&String::from_utf8_lossy(&o.stdout)))
                .map(|n| n.to_string())
                .unwrap_or_else(|| "default".to_string());
            vec![
                "ffmpeg".into(),
                "-loglevel".into(),
                "error".into(),
                "-f".into(),
                "pipewire".into(),
                "-framerate".into(),
                fps.to_string(),
                "-i".into(),
                node,
                "-vf".into(),
                crop,
                "-f".into(),
                "rawvideo".into(),
                "-pix_fmt".into(),
                "rgb24".into(),
                "pipe:1".into(),
            ]
        }
        // wf-recorder has no crop; pipe its full-screen rawvideo through an ffmpeg
        // crop (best-effort pix_fmt, converted to rgb24)
        ScreenBackend::WfRecorder => vec![
            "sh".into(),
            "-c".into(),
            format!(
                "wf-recorder --codec rawvideo --stdout 2>/dev/null | ffmpeg -loglevel error -f rawvideo -pix_fmt bgr0 -s {w}x{h} -r {fps} -i - -vf {crop} -f rawvideo -pix_fmt rgb24 pipe:1"
            ),
        ],
        // explicit last resort only: DRM/KMS grab (needs root/video group)
        ScreenBackend::Kmsgrab => vec![
            "ffmpeg".into(),
            "-loglevel".into(),
            "error".into(),
            "-f".into(),
            "kmsgrab".into(),
            "-i".into(),
            "/dev/dri/card1".into(),
            "-vf".into(),
            crop,
            "-f".into(),
            "rawvideo".into(),
            "-pix_fmt".into(),
            "rgb24".into(),
            "pipe:1".into(),
        ],
        // DS-188: the KWin path does not use backend_command (per-shot busctl call)
        ScreenBackend::KwinScreenshot => Vec::new(),
    }
}

/// Parsed busctl `CaptureWorkspace` reply:
/// `a{sv} 6 "format" u 16 "height" u 1440 ... "stride" u 13760 "type" s "raw" ... "width" u 3440`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShotInfo {
    pub w: u32,
    pub h: u32,
    pub stride: u32,
    /// true when the pipe carries raw BGRA (stride bytes/row), false for PNG
    pub raw: bool,
}

pub fn parse_shot_reply(text: &str) -> Option<ShotInfo> {
    let get_u = |key: &str| -> Option<u32> {
        let pat = format!("\"{key}\" u ");
        let i = text.find(&pat)? + pat.len();
        let rest = &text[i..];
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        rest[..end].parse().ok()
    };
    let raw = text.contains("\"type\" s \"raw\"");
    Some(ShotInfo {
        w: get_u("width")?,
        h: get_u("height")?,
        stride: get_u("stride")?,
        raw,
    })
}

/// Crop the bottom `stripe` rows of an rgb24 frame (PNG path).
pub fn frame_bottom_stripe(f: &Frame, stripe: f64) -> Frame {
    let (y0, hs) = stripe_pixels(f.h, stripe);
    let mut rgb = Vec::with_capacity(f.w as usize * hs as usize * 3);
    for y in y0..f.h {
        let row = &f.rgb[y as usize * f.w as usize * 3..(y as usize + 1) * f.w as usize * 3];
        rgb.extend_from_slice(row);
    }
    Frame { w: f.w, h: hs, rgb }
}

/// DS-188/DS-191: convert a KWin raw capture buffer (stride bytes per row) into
/// an rgb24 `Frame` of the bottom `stripe` rows. The reply's `format u 16` is
/// QImage `Format_RGBX8888`: on little-endian the bytes in memory are B,G,R,X,
/// so the `[p2, p1, p0]` swap below stays correct. The reply metadata (and thus
/// this byte order) is identical for `CaptureWorkspace`, `CaptureActiveScreen`
/// and `CaptureScreen`, so one conversion serves all three DS-191 methods.
pub fn kwin_stripe_frame(buf: &[u8], w: u32, h: u32, stride: u32, stripe: f64) -> Option<Frame> {
    let (y0, hs) = stripe_pixels(h, stripe);
    if stride < w * 4 || buf.len() < stride as usize * h as usize {
        return None;
    }
    let mut rgb = Vec::with_capacity(w as usize * hs as usize * 3);
    for y in y0..h {
        let row = &buf[y as usize * stride as usize..(y as usize + 1) * stride as usize];
        for x in 0..w as usize {
            let p = &row[x * 4..x * 4 + 4];
            rgb.extend_from_slice(&[p[2], p[1], p[0]]); // BGRA -> RGB
        }
    }
    Some(Frame { w, h: hs, rgb })
}

/// DS-188/DS-191: one KWin ScreenShot2 capture per sample. The method
/// (`CaptureActiveScreen` by default — DS-191, `CaptureWorkspace` returns an
/// all-zero buffer on some KWin builds — or `CaptureScreen <output>`) has the
/// same signature shape `… a{sv}h -> a{sv}`: the CLIENT passes its own pipe
/// write-end as the fd (busctl forwards its fd 3, which the shell points at
/// a temp file), and KWin streams the image into it. The reply line on stdout
/// carries width/height/stride/type. The reply arrives BEFORE the image is fully
/// written, so the shell keeps fd 3 open (`sleep`) and we poll the file until it
/// is complete (raw: stride*height bytes; PNG: size stable), then kill the child.
/// The destination is the UNIQUE bus name owning org.kde.KWin.ScreenShot2 (the
/// well-known org.kde.KWin name belongs to kwin_wayland_wrapper, which does not
/// export the object).
struct KwinShots {
    stripe: f64,
    method: KwinMethod,
    dest: String,
    shot: std::path::PathBuf,
    dir: std::path::PathBuf,
}

impl Drop for KwinShots {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl KwinShots {
    fn new(stripe: f64, method: KwinMethod) -> Result<Self, String> {
        let dest = screenshot2_owner()
            .ok_or("org.kde.KWin.ScreenShot2 not on the user bus (is KWin running?)")?;
        let dir = std::env::temp_dir().join(format!(
            "ds-ambilight-kwin-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        Ok(Self {
            stripe,
            method,
            dest,
            shot: dir.join("shot.bin"),
            dir,
        })
    }

    async fn sample(&mut self) -> Option<Frame> {
        let _ = std::fs::remove_file(&self.shot);
        let call = self.method.busctl_call();
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(format!(
                "exec 3>\"$0\"; busctl --user call \"$1\" /org/kde/KWin/ScreenShot2 \
                 org.kde.KWin.ScreenShot2 {call}; sleep 5"
            ))
            .arg(&self.shot)
            .arg(&self.dest)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut stdout = child.stdout.take()?;
        let mut line = String::new();
        let read = tokio::time::timeout(
            Duration::from_secs(10),
            tokio::io::AsyncBufReadExt::read_line(
                &mut tokio::io::BufReader::new(&mut stdout),
                &mut line,
            ),
        )
        .await;
        let info = match read {
            Ok(Ok(n)) if n > 0 => parse_shot_reply(&line)?,
            _ => return None,
        };
        // wait until the image is fully written (KWin replies before finishing):
        // raw => stride*height bytes; PNG => size unchanged for 400 ms
        let start = std::time::Instant::now();
        let mut last_len = 0u64;
        let mut stable_since = std::time::Instant::now();
        loop {
            let len = std::fs::metadata(&self.shot).map(|m| m.len()).unwrap_or(0);
            let done = if info.raw {
                len >= info.stride as u64 * info.h as u64
            } else {
                if len != last_len {
                    last_len = len;
                    stable_since = std::time::Instant::now();
                }
                len > 0 && stable_since.elapsed() >= Duration::from_millis(400)
            };
            if done || start.elapsed() > Duration::from_secs(10) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let _ = child.kill().await;
        let buf = std::fs::read(&self.shot).ok()?;
        if info.raw {
            kwin_stripe_frame(&buf, info.w, info.h, info.stride, self.stripe)
        } else {
            // PNG of the full workspace: decode, then crop the bottom stripe
            let full = decode_wire(&buf)?;
            Some(frame_bottom_stripe(&full, self.stripe))
        }
    }
}

/// DS-189: stripe average luminance below this counts as an all-black frame.
pub const BLACK_LUM: f64 = 0.01;

/// DS-189 black-streak detector: pure, unit-testable. `note_frame` returns true
/// exactly once when `black_ticks` consecutive all-black frames were seen.
pub struct Reprobe {
    pub black_ticks: u32,
    streak: u32,
    fired: bool,
}

impl Reprobe {
    pub fn new(black_ticks: u32) -> Self {
        Self {
            black_ticks: black_ticks.max(1),
            streak: 0,
            fired: false,
        }
    }
    /// Feed one frame's stripe luminance; true = tear down and re-probe now.
    pub fn note_frame(&mut self, lum: f64) -> bool {
        if lum < BLACK_LUM {
            self.streak += 1;
            if !self.fired && self.streak >= self.black_ticks {
                self.fired = true;
                return true;
            }
        } else {
            self.streak = 0;
            self.fired = false;
        }
        false
    }
    pub fn reset(&mut self) {
        self.streak = 0;
        self.fired = false;
    }
    pub fn streak(&self) -> u32 {
        self.streak
    }
}

/// DS-189 probe scheduler: `next_at = None` means a backend is running (not
/// probing); `Some(t)` means probe again at/after `t`.
pub struct ProbeState {
    next_at: Option<std::time::Instant>,
    pub reprobe_secs: u64,
}

impl ProbeState {
    /// Due immediately on the first sample (boot race: probe right away).
    pub fn new(reprobe_secs: u64) -> Self {
        Self {
            next_at: Some(std::time::Instant::now()),
            reprobe_secs: reprobe_secs.max(1),
        }
    }
    pub fn probing(&self) -> bool {
        self.next_at.is_some()
    }
    pub fn due(&self, now: std::time::Instant) -> bool {
        self.next_at.is_some_and(|t| now >= t)
    }
    pub fn mark_failed(&mut self, now: std::time::Instant) {
        self.next_at = Some(now + Duration::from_secs(self.reprobe_secs));
    }
    pub fn mark_found(&mut self) {
        self.next_at = None;
    }
}

/// DS-184/DS-188/DS-189/DS-191 screen source: the bottom stripe of the screen.
/// Pipe backends stream rawvideo rgb24 from a subprocess; the KWin backend takes
/// one D-Bus screenshot per sample (`screen.kwin_method`, default
/// `CaptureActiveScreen`). The stripe is FACING-oriented, so the pipeline maps
/// band rects with rot 0 for the "screen" frame (see frame_module_rot).
/// DS-189: when no backend is running (boot: no session bus/KWin yet) the source
/// re-probes every `screen.reprobe_secs`. DS-191: when a running backend yields
/// `screen.black_ticks` consecutive all-black frames it is BLACKLISTED for
/// `screen.blacklist_secs` and the next unblacklisted candidate is probed
/// instead (Wayland: kwin → pipewire, never x11grab); expired entries become
/// eligible again; if all candidates are blacklisted it keeps probing every
/// `reprobe_secs` and logs that state once per blacklist window, never per tick.
/// "Found" means NON-BLACK: `screen backend found` + `probe.mark_found()` fire
/// only once the running backend produced a frame with stripe luminance >=
/// BLACK_LUM. The black-streak WARN is rate-limited to once per 60 s per backend
/// (stormguard DS-163..166); no per-frame/per-event logging anywhere.
/// Test hook: `DS_AMBILIGHT_SCREEN_CMD` (spawn this instead of the detected
/// backend) and `DS_AMBILIGHT_SCREEN_GEOM` ("WxH" stripe size override).
pub struct ScreenSource {
    cfg: crate::config::ScreenCfg,
    /// None = probing (no backend running)
    mode: Option<ScreenMode>,
    /// Which candidate the running mode implements (blacklist/log key).
    backend: Option<BackendId>,
    probe: ProbeState,
    black: Reprobe,
    /// DS-191: blacklisted backends with their expiry instants.
    blacklist: Blacklist,
    /// DS-191: rate gate for the black-streak WARN (once per 60 s per backend).
    warn_gate: RateGate<BackendId>,
    /// DS-191: last time the "all backends blacklisted" line was logged.
    all_black_logged: Option<std::time::Instant>,
    /// DS-191: the running backend has produced a non-black frame.
    found: bool,
}

enum ScreenMode {
    Pipe {
        cmd: Vec<String>,
        w: u32,
        h: u32,
        child: Option<Child>,
        frame_bytes: usize,
        retry_at: Option<std::time::Instant>,
    },
    Kwin(KwinShots),
}

/// DS-191: how often the black-streak WARN may fire per backend.
pub const BLACK_WARN_WINDOW: Duration = Duration::from_secs(60);

impl ScreenSource {
    pub fn start(cfg: &crate::config::ScreenCfg) -> Result<Self, String> {
        let mut src = Self {
            cfg: cfg.clone(),
            mode: None,
            backend: None,
            probe: ProbeState::new(cfg.reprobe_secs),
            black: Reprobe::new(cfg.black_ticks),
            blacklist: Blacklist::new(),
            warn_gate: RateGate::new(BLACK_WARN_WINDOW),
            all_black_logged: None,
            found: false,
        };
        // DS-191: start the first unblacklisted candidate right away, but do NOT
        // mark found yet — "found" is only declared on a non-black frame (sample)
        let now = std::time::Instant::now();
        match src.pick_candidate(now) {
            Some(id) => match Self::build_mode_for(&src.cfg, id) {
                Ok((mode, name)) => {
                    crate::log_info!("ds-antilight: screen backend candidate: {name}");
                    src.mode = Some(mode);
                    src.backend = Some(id);
                }
                Err(e) => {
                    crate::log_info!(
                        "ds-antilight: screen backend {} unavailable at startup ({e}); re-probing every {}s",
                        id.name(),
                        cfg.reprobe_secs
                    );
                }
            },
            None => {
                crate::log_info!(
                    "ds-antilight: no screen backend at startup; re-probing every {}s",
                    cfg.reprobe_secs
                );
            }
        }
        Ok(src)
    }

    /// DS-191: the first candidate that is not blacklisted at `now`.
    fn pick_candidate(&self, now: std::time::Instant) -> Option<BackendId> {
        self.blacklist
            .eligible(candidate_ids(&self.cfg), now)
            .into_iter()
            .next()
    }

    /// Build the concrete source mode for one candidate.
    fn build_mode_for(
        cfg: &crate::config::ScreenCfg,
        id: BackendId,
    ) -> Result<(ScreenMode, &'static str), String> {
        // test/override hook
        if id == BackendId::TestHook {
            let cmd = std::env::var("DS_AMBILIGHT_SCREEN_CMD")
                .map_err(|_| "DS_AMBILIGHT_SCREEN_CMD vanished".to_string())?;
            let geom = std::env::var("DS_AMBILIGHT_SCREEN_GEOM")
                .ok()
                .and_then(|g| {
                    let (w, h) = g.split_once('x')?;
                    Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))
                })
                .unwrap_or((480, 24));
            let (w, h) = geom;
            return Ok((
                ScreenMode::Pipe {
                    cmd: vec!["sh".into(), "-c".into(), cmd],
                    w,
                    h,
                    child: None,
                    frame_bytes: (w as usize) * (h as usize) * 3,
                    retry_at: None,
                },
                id.name(),
            ));
        }
        let backend = match id {
            BackendId::Real(b) => b,
            BackendId::TestHook => unreachable!("handled above"),
        };
        if backend == ScreenBackend::KwinScreenshot {
            return Ok((
                ScreenMode::Kwin(KwinShots::new(cfg.stripe, cfg.kwin_method.clone())?),
                backend.name(),
            ));
        }
        let geom = screen_geometry()
            .ok_or("cannot determine primary screen geometry (wlr-randr/xrandr)")?;
        let (_, _, w, h) = geom;
        let (_, hs) = stripe_pixels(h, cfg.stripe);
        let cmd = backend_command(backend, geom, cfg.stripe, cfg.fps);
        Ok((
            ScreenMode::Pipe {
                cmd,
                w,
                h: hs,
                child: None,
                frame_bytes: (w as usize) * (hs as usize) * 3,
                retry_at: None,
            },
            backend.name(),
        ))
    }

    async fn spawn_pipe(cmd: &[String], slot: &mut Option<Child>) -> std::io::Result<()> {
        let mut c = Command::new(&cmd[0]);
        c.args(&cmd[1..])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        *slot = Some(c.spawn()?);
        Ok(())
    }

    /// Read one stripe frame. `None` when probing or on EOF/error (pipe respawns
    /// with backoff; DS-189/DS-191 re-probe the backend on the configured interval,
    /// skipping blacklisted candidates).
    pub async fn sample(&mut self) -> Option<Frame> {
        // DS-189/DS-191: no backend running (boot race, or blacklisted) ->
        // re-probe on the interval, skipping blacklisted candidates
        if self.mode.is_none() {
            let now = std::time::Instant::now();
            if !self.probe.due(now) {
                return None;
            }
            self.blacklist.purge_expired(now);
            let cands = candidate_ids(&self.cfg);
            match self.pick_candidate(now) {
                Some(id) => match Self::build_mode_for(&self.cfg, id) {
                    Ok((mode, name)) => {
                        // DS-191: candidate started, but "found" is only declared on
                        // a non-black frame below — a black backend cannot flap it
                        crate::log_info!("ds-antilight: screen backend candidate: {name}");
                        self.mode = Some(mode);
                        self.backend = Some(id);
                        self.found = false;
                        self.black.reset();
                    }
                    Err(e) => {
                        crate::log_debug!(
                            "ds-antilight: screen backend {} failed to start ({e}); next probe in {}s",
                            id.name(),
                            self.cfg.reprobe_secs
                        );
                        self.probe.mark_failed(now);
                        return None;
                    }
                },
                None => {
                    if cands.is_empty() {
                        crate::log_debug!(
                            "ds-antilight: no screen backend candidates; next probe in {}s",
                            self.cfg.reprobe_secs
                        );
                    } else {
                        // all candidates blacklisted: log once per blacklist window,
                        // never per tick (stormguard DS-163..166)
                        let window = Duration::from_secs(self.cfg.blacklist_secs.max(1));
                        if self
                            .all_black_logged
                            .is_none_or(|t| now.duration_since(t) >= window)
                        {
                            crate::log_warn!(
                                "ds-antilight: all screen backends blacklisted; retrying every {}s until one expires",
                                self.cfg.reprobe_secs
                            );
                            self.all_black_logged = Some(now);
                        }
                    }
                    self.probe.mark_failed(now);
                    return None;
                }
            }
        }
        let frame = match self.mode.as_mut().unwrap() {
            ScreenMode::Kwin(k) => k.sample().await,
            ScreenMode::Pipe {
                cmd,
                w,
                h,
                child,
                frame_bytes,
                retry_at,
            } => {
                if child.is_none() {
                    if let Some(at) = retry_at {
                        if std::time::Instant::now() < *at {
                            return None;
                        }
                    }
                    if Self::spawn_pipe(cmd, child).await.is_err() {
                        *retry_at = Some(std::time::Instant::now() + Duration::from_secs(2));
                        return None;
                    }
                }
                let mut ch = child.take().unwrap();
                let mut stdout = ch.stdout.take().unwrap();
                let mut buf = vec![0u8; *frame_bytes];
                let read =
                    tokio::time::timeout(Duration::from_secs(2), stdout.read_exact(&mut buf)).await;
                match read {
                    Ok(Ok(_)) => {
                        ch.stdout = Some(stdout);
                        *child = Some(ch);
                        Some(Frame {
                            w: *w,
                            h: *h,
                            rgb: buf,
                        })
                    }
                    _ => {
                        let _ = ch.kill().await;
                        *retry_at = Some(std::time::Instant::now() + Duration::from_secs(2));
                        return None;
                    }
                }
            }
        }?;
        // DS-189/DS-191: luminance decides "found" and the black streak.
        let lum = crate::color::rel_luminance(frame.region_average([0.0, 0.0, 1.0, 1.0]));
        if lum >= BLACK_LUM {
            // DS-191: found means NON-BLACK — only now do we stop re-probing
            if !self.found {
                let name = self.backend.map(BackendId::name).unwrap_or("?");
                crate::log_info!("ds-antilight: screen backend found: {name}; re-probing stops");
                self.probe.mark_found();
                self.found = true;
            }
            self.black.reset();
            return Some(frame);
        }
        // all-black frame: the streak is tracked every frame; on fire, blacklist
        // the running backend and fall through to the next candidate. The WARN
        // itself is rate-limited to once per BLACK_WARN_WINDOW per backend.
        if self.black.note_frame(lum) {
            let now = std::time::Instant::now();
            let id = self.backend.unwrap_or(BackendId::TestHook);
            if self.warn_gate.allow(id, now) {
                crate::log_warn!(
                    "ds-antilight: {} consecutive all-black stripe frames on {}; blacklisting it for {}s",
                    self.cfg.black_ticks,
                    id.name(),
                    self.cfg.blacklist_secs
                );
            }
            self.blacklist.add(id, now, self.cfg.blacklist_secs);
            let next = self.pick_candidate(now);
            match next {
                Some(n) => crate::log_info!(
                    "ds-antilight: falling through to screen backend {}",
                    n.name()
                ),
                None => crate::log_info!(
                    "ds-antilight: no unblacklisted screen backend left; re-probing every {}s",
                    self.cfg.reprobe_secs
                ),
            }
            self.black.reset();
            self.mode = None;
            self.backend = None;
            self.found = false;
            self.probe = ProbeState::new(self.cfg.reprobe_secs); // due immediately
            return None;
        }
        // black but the streak has not fired yet: keep sampling the running
        // backend, but do not count it as found
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgb;

    #[test]
    fn port_file_resolves_and_rereads_on_change() {
        // DS-179: the daemon republishes <data-dir>/http.port on restart with a
        // new port; the helper re-reads it on reconnect
        let dir = tempfile::tempdir().unwrap();
        let pf = dir.path().join("http.port");
        std::fs::write(&pf, "35657\n").unwrap();
        assert_eq!(resolve_port_file(&pf), Some(35657));
        std::fs::write(&pf, "35357\n").unwrap(); // daemon restarted, new port
        assert_eq!(resolve_port_file(&pf), Some(35357));
        std::fs::write(&pf, "garbage\n").unwrap();
        assert_eq!(resolve_port_file(&pf), None);
        std::fs::remove_file(&pf).unwrap();
        assert_eq!(resolve_port_file(&pf), None);
    }

    #[test]
    fn decodes_jpeg_and_png_wire_frames() {
        // synthetic PNG
        let img = image::RgbImage::from_fn(8, 8, |_, _| image::Rgb([1u8, 2, 3]));
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let f = decode_wire(&png.into_inner()).unwrap();
        assert_eq!((f.w, f.h), (8, 8));
        assert_eq!(f.pixel(4, 4), Rgb(1, 2, 3));
        // synthetic JPEG
        let mut jpg = std::io::Cursor::new(Vec::new());
        let img2 = image::RgbImage::from_fn(8, 8, |_, _| image::Rgb([1u8, 2, 3]));
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 90)
            .encode_image(&image::DynamicImage::ImageRgb8(img2))
            .unwrap();
        let f = decode_wire(&jpg.into_inner()).unwrap();
        assert_eq!((f.w, f.h), (8, 8));
        let p = f.pixel(4, 4);
        assert!(
            p.0.abs_diff(1) <= 3 && p.1.abs_diff(2) <= 3 && p.2.abs_diff(3) <= 3,
            "{p:?}"
        );
        assert!(decode_wire(b"not an image").is_none());
    }

    // DS-184: screen capture backend detection and stripe geometry

    fn inputs(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn ds188_detect_backend_order() {
        use super::Session;
        // (a) Wayland + KWin -> native kwin-screenshot (DS-188), regardless of
        // ffmpeg demuxers or DISPLAY
        assert_eq!(
            detect_backend(Session::Wayland, true, &inputs(&["x11grab"]), false),
            Some(ScreenBackend::KwinScreenshot)
        );
        assert_eq!(
            detect_backend(Session::Wayland, true, &inputs(&[]), true),
            Some(ScreenBackend::KwinScreenshot)
        );
        // (b) Wayland without KWin -> pipewire when the demuxer exists
        assert_eq!(
            detect_backend(
                Session::Wayland,
                false,
                &inputs(&["pipewire", "x11grab"]),
                true
            ),
            Some(ScreenBackend::Pipewire)
        );
        // Wayland without KWin/pipewire: x11grab only with a real DISPLAY
        // (no "assume XWayland :0" hack — the XWayland root is black on KDE)
        assert_eq!(
            detect_backend(Session::Wayland, false, &inputs(&["x11grab"]), true),
            Some(ScreenBackend::X11Grab)
        );
        assert_eq!(
            detect_backend(Session::Wayland, false, &inputs(&["x11grab"]), false),
            None
        );
        assert_eq!(
            detect_backend(Session::Wayland, false, &inputs(&["v4l2"]), false),
            None
        );
        // (c) X11 session -> x11grab
        assert_eq!(
            detect_backend(Session::X11, false, &inputs(&["x11grab"]), true),
            Some(ScreenBackend::X11Grab)
        );
        // kmsgrab is NEVER auto-detected, even on X11 with the demuxer present
        assert_eq!(
            detect_backend(Session::X11, false, &inputs(&["kmsgrab"]), true),
            None
        );
        assert_eq!(
            detect_backend(Session::Other, true, &inputs(&["x11grab"]), true),
            None
        );
    }

    #[test]
    fn ds188_backend_config_names() {
        assert_eq!(
            ScreenBackend::from_config("kwin-screenshot"),
            Some(ScreenBackend::KwinScreenshot)
        );
        assert_eq!(
            ScreenBackend::from_config("kmsgrab"),
            Some(ScreenBackend::Kmsgrab)
        );
        assert_eq!(ScreenBackend::from_config("bogus"), None);
        assert_eq!(ScreenBackend::KwinScreenshot.name(), "kwin-screenshot");
    }

    #[test]
    fn ds188_parse_screenshot2_owner() {
        // busctl --user list: well-known name line carries the unique name first
        let text = ":1.74  4408  kwin_wayland_wr  catwars  :1.74  user@1000.service  -  -\n\
                    org.kde.KWin  4408  kwin_wayland_wr  catwars  :1.74  user@1000.service  -  -\n\
                    :1.93  4454  kwin_wayland  catwars  :1.93  user@1000.service  -  -\n\
                    org.kde.KWin.ScreenShot2  4454  kwin_wayland  catwars  :1.93  user@1000.service  -  -\n";
        assert_eq!(parse_screenshot2_owner(text), Some(":1.93".to_string()));
        assert!(parse_bus_has_kwin(text));
        assert_eq!(parse_screenshot2_owner("nothing here"), None);
    }

    #[test]
    fn ds188_parse_shot_reply() {
        let line = "a{sv} 6 \"format\" u 16 \"height\" u 1440 \"scale\" d 1 \"stride\" u 13760 \"type\" s \"raw\" \"width\" u 3440";
        let info = parse_shot_reply(line).unwrap();
        assert_eq!((info.w, info.h, info.stride), (3440, 1440, 13760));
        assert!(info.raw);
        let png = "a{sv} 3 \"height\" u 1440 \"type\" s \"png\" \"width\" u 3440 \"stride\" u 0";
        let info = parse_shot_reply(png).unwrap();
        assert!(!info.raw);
        assert_eq!((info.w, info.h), (3440, 1440));
        assert!(parse_shot_reply("garbage").is_none());
    }

    #[test]
    fn ds188_kwin_stripe_frame_bgra() {
        // 4x2 BGRA buffer: top row red, bottom row blue
        let mut buf = Vec::new();
        for _ in 0..4 {
            buf.extend_from_slice(&[0x00, 0x00, 0xFF, 0xFF]); // BGRA red
        }
        for _ in 0..4 {
            buf.extend_from_slice(&[0xFF, 0x00, 0x00, 0xFF]); // BGRA blue
        }
        let f = kwin_stripe_frame(&buf, 4, 2, 16, 0.5).unwrap();
        assert_eq!((f.w, f.h), (4, 1), "bottom half only");
        assert_eq!(&f.rgb[0..3], &[0, 0, 255], "BGRA -> RGB swizzle");
        // truncated buffer rejected
        assert!(kwin_stripe_frame(&buf[..10], 4, 2, 16, 0.5).is_none());
    }

    #[test]
    fn ds188_frame_bottom_stripe_png_path() {
        // synthetic 8x4 rgb frame, bottom half green
        let mut rgb = Vec::new();
        for y in 0..4u32 {
            for _ in 0..8u32 {
                if y >= 2 {
                    rgb.extend_from_slice(&[0, 200, 0]);
                } else {
                    rgb.extend_from_slice(&[200, 0, 0]);
                }
            }
        }
        let full = Frame { w: 8, h: 4, rgb };
        let st = frame_bottom_stripe(&full, 0.5);
        assert_eq!((st.w, st.h), (8, 2));
        assert_eq!(&st.rgb[0..3], &[0, 200, 0]);
    }

    #[test]
    fn ds189_reprobe_black_streak_fires_once() {
        let mut r = Reprobe::new(5);
        for i in 1..5 {
            assert!(!r.note_frame(0.0), "streak {i} < 5 must not fire");
            assert_eq!(r.streak(), i);
        }
        assert!(r.note_frame(0.0), "5th consecutive black frame fires");
        // fires exactly once: further black frames do not re-fire
        assert!(!r.note_frame(0.0));
        assert!(!r.note_frame(0.0));
        // a non-black frame resets the streak (and re-arms)
        assert!(!r.note_frame(0.5));
        assert_eq!(r.streak(), 0);
        for _ in 0..4 {
            assert!(!r.note_frame(0.0));
        }
        assert!(r.note_frame(0.0), "fires again after a reset + new streak");
        // threshold just below BLACK_LUM counts as black; just above does not
        let mut r = Reprobe::new(1);
        assert!(r.note_frame(BLACK_LUM - 0.001));
        let mut r = Reprobe::new(1);
        assert!(!r.note_frame(BLACK_LUM + 0.001));
        // reset clears
        r.reset();
        assert_eq!(r.streak(), 0);
    }

    #[test]
    fn ds189_probe_state_transitions() {
        use std::time::Instant;
        let mut p = ProbeState::new(10);
        assert!(p.probing());
        let t0 = Instant::now();
        assert!(p.due(t0), "due immediately at startup (boot race)");
        p.mark_failed(t0);
        assert!(p.probing());
        assert!(
            !p.due(t0 + Duration::from_secs(9)),
            "not due before the interval"
        );
        assert!(p.due(t0 + Duration::from_secs(10)), "due at the interval");
        // None -> Some on a later probe: backend appears, probing stops
        p.mark_found();
        assert!(!p.probing());
        assert!(
            !p.due(t0 + Duration::from_secs(3600)),
            "found: never due again"
        );
        // after a black-streak teardown the state is re-created due immediately
        let p = ProbeState::new(10);
        assert!(p.due(Instant::now()));
        // reprobe_secs clamped to >= 1
        assert_eq!(ProbeState::new(0).reprobe_secs, 1);
    }

    #[test]
    fn ds184_stripe_crop_and_pixels() {
        assert_eq!(stripe_crop_filter(0.08), "crop=iw:ih*0.08:0:ih*(1-0.08)");
        // 1440-high screen, 8% stripe -> 115 px tall at the bottom (y0 = 1325)
        assert_eq!(stripe_pixels(1440, 0.08), (1325, 115));
        assert_eq!(stripe_pixels(272, 0.5), (136, 136));
        // degenerate stripe still yields >= 1 px
        assert_eq!(stripe_pixels(10, 0.01).1, 1);
    }

    #[test]
    fn ds184_parse_xrandr_primary_and_fallback() {
        let text = "Screen 0: minimum 320 x 200, current 3440 x 1440, maximum 16384 x 16384\n                    HDMI-1 disconnected (normal left inverted right x axis y axis)\n                    DP-1 connected primary 3440x1440+0+0 (normal left inverted right x axis y axis) 527mm x 296mm\n                    DP-2 connected 1920x1080+3440+180 (normal left inverted right x axis y axis) 509mm x 286mm\n";
        assert_eq!(parse_xrandr(text), Some((0, 0, 3440, 1440)));
        // no primary marker -> first connected output
        let text2 = "DP-1 connected 1920x1080+3440+180 (normal left)\nDP-2 connected 2560x1440+0+0 (normal left)\n";
        assert_eq!(parse_xrandr(text2), Some((3440, 180, 1920, 1080)));
        assert_eq!(parse_xrandr("nothing connected"), None);
    }

    #[test]
    fn ds184_parse_wlr_json() {
        let text = r#"[{"name":"DP-1","enabled":true,
            "current_mode":{"width":3440,"height":1440,"refresh":60000},
            "position":{"x":0,"y":0}},
            {"name":"HDMI-1","enabled":false}]"#;
        assert_eq!(parse_wlr_json(text), Some((0, 0, 3440, 1440)));
        assert_eq!(parse_wlr_json(r#"[{"name":"X","enabled":false}]"#), None);
    }

    #[test]
    fn ds184_parse_pw_dump_video_source() {
        let text = r#"[{"id":41,"info":{"media.class":"Audio/Source"}},
                        {"id":57,"info":{"media.class":"Video/Source"}}]"#;
        assert_eq!(parse_pw_dump(text), Some(57));
        assert_eq!(
            parse_pw_dump(r#"[{"id":41,"info":{"media.class":"Stream/Output/Audio"}}]"#),
            None
        );
    }

    #[test]
    fn ds187_parse_demuxer_names_fixed_width_flags() {
        // device demuxers carry a two-char flags field: " D d x11grab"
        let text = "Formats:\n D.. = Demuxing supported\n ---\n D   3dostr          3DO STR\n D d video4linux2,v4l2 Video4Linux2 device grab\n D d x11grab         X11 screen capture, using XCB\n";
        let names = parse_demuxer_names(text);
        assert!(names.iter().any(|n| n == "x11grab"), "{names:?}");
        assert!(names.iter().any(|n| n == "video4linux2,v4l2"), "{names:?}");
        assert!(names.iter().any(|n| n == "3dostr"), "{names:?}");
        assert!(!names.iter().any(|n| n == "d"), "{names:?}");
    }

    #[test]
    fn ds184_backend_command_x11grab_crops_stripe() {
        let cmd = backend_command(ScreenBackend::X11Grab, (0, 0, 3440, 1440), 0.08, 10);
        let joined = cmd.join(" ");
        assert!(joined.contains("-f x11grab"), "{joined}");
        assert!(joined.contains("-video_size 3440x1440"), "{joined}");
        assert!(joined.contains("crop=iw:ih*0.08:0:ih*(1-0.08)"), "{joined}");
        assert!(joined.contains("-pix_fmt rgb24"), "{joined}");
        assert!(joined.ends_with("pipe:1"), "{joined}");
    }

    // DS-191: KWin method selection

    #[test]
    fn ds191_kwin_method_parse_and_busctl_call() {
        assert_eq!(
            KwinMethod::parse("active-screen"),
            Some(KwinMethod::ActiveScreen)
        );
        assert_eq!(KwinMethod::parse("workspace"), Some(KwinMethod::Workspace));
        assert_eq!(
            KwinMethod::parse("screen:DP-1"),
            Some(KwinMethod::Screen("DP-1".into()))
        );
        // rejected
        for bad in [
            "",
            "bogus",
            "screen:",
            "active_screen",
            "SCREEN:DP-1",
            "screen",
        ] {
            assert!(KwinMethod::parse(bad).is_none(), "{bad:?}");
        }
        // output names may themselves contain colons
        assert_eq!(
            KwinMethod::parse("screen:DP-1:x"),
            Some(KwinMethod::Screen("DP-1:x".into()))
        );
        // config string round-trip
        assert_eq!(KwinMethod::default().as_str(), "active-screen");
        assert_eq!(KwinMethod::ActiveScreen.as_str(), "active-screen");
        assert_eq!(KwinMethod::Workspace.as_str(), "workspace");
        assert_eq!(KwinMethod::Screen("DP-1".into()).as_str(), "screen:DP-1");
        // busctl call fragments: same a{sv}h shape, CaptureScreen adds the s arg
        assert_eq!(
            KwinMethod::ActiveScreen.busctl_call(),
            "CaptureActiveScreen a{sv}h 1 include-cursor b false 3"
        );
        assert_eq!(
            KwinMethod::Workspace.busctl_call(),
            "CaptureWorkspace a{sv}h 1 include-cursor b false 3"
        );
        assert_eq!(
            KwinMethod::Screen("DP-1".into()).busctl_call(),
            "CaptureScreen sa{sv}h 'DP-1' 1 include-cursor b false 3"
        );
        // shell-quoting of a hostile output name
        assert_eq!(
            KwinMethod::Screen("x';rm -rf /;'".into()).busctl_call(),
            "CaptureScreen sa{sv}h 'x'\\'';rm -rf /;'\\''' 1 include-cursor b false 3"
        );
        // serde: string form in JSON, unknown rejected
        let v = serde_json::to_value(KwinMethod::Screen("HDMI-A-1".into())).unwrap();
        assert_eq!(v, serde_json::json!("screen:HDMI-A-1"));
        let m: KwinMethod = serde_json::from_value(serde_json::json!("workspace")).unwrap();
        assert_eq!(m, KwinMethod::Workspace);
        assert!(serde_json::from_value::<KwinMethod>(serde_json::json!("nope")).is_err());
    }

    // DS-191: blacklist add / expiry / skip

    #[test]
    fn ds191_blacklist_add_expiry_skip() {
        use std::time::Instant;
        let t0 = Instant::now();
        let mut bl = Blacklist::new();
        assert!(bl.is_empty());
        assert!(!bl.is_blacklisted(BackendId::Real(ScreenBackend::KwinScreenshot), t0));
        let until = bl.add(BackendId::Real(ScreenBackend::KwinScreenshot), t0, 300);
        assert_eq!(until, t0 + Duration::from_secs(300));
        assert!(bl.is_blacklisted(BackendId::Real(ScreenBackend::KwinScreenshot), t0));
        assert!(bl.is_blacklisted(
            BackendId::Real(ScreenBackend::KwinScreenshot),
            t0 + Duration::from_secs(299)
        ));
        // expired at exactly `until`
        assert!(!bl.is_blacklisted(
            BackendId::Real(ScreenBackend::KwinScreenshot),
            t0 + Duration::from_secs(300)
        ));
        // re-adding replaces (extends) the entry
        let until2 = bl.add(
            BackendId::Real(ScreenBackend::KwinScreenshot),
            t0 + Duration::from_secs(10),
            300,
        );
        assert_eq!(until2, t0 + Duration::from_secs(310));
        assert_eq!(bl.len(), 1, "re-add replaces, not appends");
        // other backends unaffected
        assert!(!bl.is_blacklisted(BackendId::Real(ScreenBackend::Pipewire), t0));
        // purge_expired drops only expired entries
        bl.add(BackendId::Real(ScreenBackend::Pipewire), t0, 5);
        assert_eq!(bl.purge_expired(t0 + Duration::from_secs(6)), 1);
        assert_eq!(bl.len(), 1);
        assert!(bl.is_blacklisted(
            BackendId::Real(ScreenBackend::KwinScreenshot),
            t0 + Duration::from_secs(6)
        ));
        assert_eq!(bl.purge_expired(t0 + Duration::from_secs(400)), 1);
        assert!(bl.is_empty());
        // eligible() preserves order and skips blacklisted
        let mut bl = Blacklist::new();
        let all = vec![
            BackendId::Real(ScreenBackend::KwinScreenshot),
            BackendId::Real(ScreenBackend::Pipewire),
            BackendId::TestHook,
        ];
        bl.add(BackendId::Real(ScreenBackend::KwinScreenshot), t0, 300);
        assert_eq!(
            bl.eligible(all.clone(), t0),
            vec![
                BackendId::Real(ScreenBackend::Pipewire),
                BackendId::TestHook
            ]
        );
        // after expiry the entry is eligible again
        assert_eq!(bl.eligible(all.clone(), t0 + Duration::from_secs(301)), all);
        // secs clamped to >= 1
        let mut bl = Blacklist::new();
        let u = bl.add(BackendId::TestHook, t0, 0);
        assert_eq!(u, t0 + Duration::from_secs(1));
    }

    // DS-191: fallthrough order — kwin blacklisted on Wayland -> pipewire next,
    // and never x11grab on Wayland

    #[test]
    fn ds191_fallthrough_order_wayland_kwin_blacklisted() {
        use std::time::Instant;
        let t0 = Instant::now();
        // Wayland + KWin + pipewire demuxer: candidate order kwin -> pipewire
        let cands = candidate_backends(
            Session::Wayland,
            true,
            &inputs(&["pipewire", "x11grab"]),
            true, // DISPLAY set (XWayland) — still NO x11grab on Wayland
        );
        assert_eq!(
            cands,
            vec![ScreenBackend::KwinScreenshot, ScreenBackend::Pipewire],
            "Wayland candidates: kwin -> pipewire, never x11grab"
        );
        let ids: Vec<BackendId> = cands.into_iter().map(BackendId::Real).collect();
        let mut bl = Blacklist::new();
        assert_eq!(
            bl.eligible(ids.clone(), t0),
            vec![
                BackendId::Real(ScreenBackend::KwinScreenshot),
                BackendId::Real(ScreenBackend::Pipewire)
            ]
        );
        // kwin fires the black streak -> blacklisted -> pipewire is next
        bl.add(BackendId::Real(ScreenBackend::KwinScreenshot), t0, 300);
        assert_eq!(
            bl.eligible(ids.clone(), t0),
            vec![BackendId::Real(ScreenBackend::Pipewire)],
            "kwin blacklisted on Wayland -> pipewire candidate"
        );
        // both blacklisted -> empty (keep probing, log once per window)
        bl.add(BackendId::Real(ScreenBackend::Pipewire), t0, 300);
        assert!(bl.eligible(ids.clone(), t0).is_empty());
        // after expiry, kwin is eligible again
        assert_eq!(
            bl.eligible(ids.clone(), t0 + Duration::from_secs(301))
                .len(),
            2
        );
        // X11 session: x11grab only
        assert_eq!(
            candidate_backends(Session::X11, false, &inputs(&["x11grab"]), true),
            vec![ScreenBackend::X11Grab]
        );
        assert!(candidate_backends(Session::X11, false, &inputs(&["x11grab"]), false).is_empty());
        // DS-194: Other + KWin on the bus -> kwin-screenshot (was empty before)
        assert_eq!(
            candidate_backends(Session::Other, true, &inputs(&["pipewire"]), true),
            vec![ScreenBackend::KwinScreenshot]
        );
        // Wayland without KWin: pipewire only (no x11grab fallthrough)
        assert_eq!(
            candidate_backends(Session::Wayland, false, &inputs(&["x11grab"]), true),
            Vec::<ScreenBackend>::new()
        );
    }

    // DS-194: the KWin bus-name probe is checked FIRST, regardless of session —
    // a systemd user service started without XDG_SESSION_TYPE/WAYLAND_DISPLAY
    // (Session::Other) must still find KWin capture, because availability really
    // comes from the user bus, not from session env.

    #[test]
    fn ds194_candidate_backends_kwin_regardless_of_session() {
        use std::time::Instant;
        // Other + KWin on the bus -> [kwin-screenshot], even with pipewire/x11grab
        // demuxers and DISPLAY present (session gates only the other candidates)
        assert_eq!(
            candidate_backends(
                Session::Other,
                true,
                &inputs(&["pipewire", "x11grab"]),
                true
            ),
            vec![ScreenBackend::KwinScreenshot],
            "Other + kwin -> kwin (the early-boot fix)"
        );
        // Other without KWin -> empty, even with pipewire/x11grab/DISPLAY
        assert_eq!(
            candidate_backends(
                Session::Other,
                false,
                &inputs(&["pipewire", "x11grab"]),
                true
            ),
            Vec::<ScreenBackend>::new(),
            "Other + no kwin -> empty"
        );
        // Wayland unchanged: kwin -> pipewire, never x11grab
        assert_eq!(
            candidate_backends(
                Session::Wayland,
                true,
                &inputs(&["pipewire", "x11grab"]),
                true
            ),
            vec![ScreenBackend::KwinScreenshot, ScreenBackend::Pipewire]
        );
        assert_eq!(
            candidate_backends(Session::Wayland, false, &inputs(&["pipewire"]), false),
            vec![ScreenBackend::Pipewire]
        );
        assert_eq!(
            candidate_backends(Session::Wayland, false, &inputs(&["x11grab"]), true),
            Vec::<ScreenBackend>::new(),
            "still no x11grab on Wayland"
        );
        // X11 unchanged: x11grab with a real DISPLAY; with KWin on the bus kwin
        // is first (the bus probe wins regardless of session)
        assert_eq!(
            candidate_backends(Session::X11, false, &inputs(&["x11grab"]), true),
            vec![ScreenBackend::X11Grab]
        );
        assert_eq!(
            candidate_backends(Session::X11, false, &inputs(&["x11grab"]), false),
            Vec::<ScreenBackend>::new()
        );
        assert_eq!(
            candidate_backends(Session::X11, true, &inputs(&["x11grab"]), true),
            vec![ScreenBackend::KwinScreenshot, ScreenBackend::X11Grab]
        );
        // blacklist interplay on Other+kwin: blacklisting kwin leaves nothing
        let t0 = Instant::now();
        let ids: Vec<BackendId> = vec![BackendId::Real(ScreenBackend::KwinScreenshot)];
        let mut bl = Blacklist::new();
        assert_eq!(bl.eligible(ids.clone(), t0), ids);
        bl.add(BackendId::Real(ScreenBackend::KwinScreenshot), t0, 300);
        assert!(
            bl.eligible(vec![BackendId::Real(ScreenBackend::KwinScreenshot)], t0)
                .is_empty(),
            "Other+kwin blacklisted -> no candidates"
        );
    }

    // DS-191: WARN rate-limit gate (once per window per key, clock injected)

    #[test]
    fn ds191_rate_gate_window_per_key() {
        use std::time::Instant;
        let t0 = Instant::now();
        let mut g: RateGate<BackendId> = RateGate::new(Duration::from_secs(60));
        let k = BackendId::Real(ScreenBackend::KwinScreenshot);
        assert!(g.allow(k, t0), "first emission allowed");
        assert!(
            !g.allow(k, t0 + Duration::from_secs(1)),
            "within window: gated"
        );
        assert!(!g.allow(k, t0 + Duration::from_secs(59)));
        assert!(
            g.allow(k, t0 + Duration::from_secs(60)),
            "window elapsed: allowed again"
        );
        assert!(!g.allow(k, t0 + Duration::from_secs(61)));
        // a different key is independent
        let p = BackendId::Real(ScreenBackend::Pipewire);
        assert!(g.allow(p, t0 + Duration::from_secs(61)));
        assert!(g.allow(BackendId::TestHook, t0 + Duration::from_secs(61)));
    }

    /// DS-191 integration through `ScreenSource::sample`: the
    /// `DS_AMBILIGHT_SCREEN_CMD` hook emits black frames, the black-streak fires,
    /// the hook backend is blacklisted and skipped on re-probe (even though it
    /// would now emit bright frames), and after the blacklist expires the
    /// re-probed source is only marked "found" once a non-black frame arrives.
    #[tokio::test(flavor = "multi_thread")]
    async fn ds191_screen_source_blacklist_advance_and_found_only_on_luminance() {
        let tmp = tempfile::tempdir().unwrap();
        let raw = tmp.path().join("stripe.raw");
        let solid = |g: u8| {
            let mut v = Vec::with_capacity(60 * 6 * 3);
            for _ in 0..60 * 6 {
                v.extend_from_slice(&[g, g, g]);
            }
            v
        };
        std::fs::write(&raw, solid(0)).unwrap(); // black frames
        std::env::set_var(
            "DS_AMBILIGHT_SCREEN_CMD",
            format!("while true; do cat {}; sleep 0.02; done", raw.display()),
        );
        std::env::set_var("DS_AMBILIGHT_SCREEN_GEOM", "60x6");

        let cfg = crate::config::ScreenCfg {
            black_ticks: 3,
            reprobe_secs: 1,
            blacklist_secs: 1,
            ..Default::default()
        };
        let mut src = ScreenSource::start(&cfg).unwrap();
        assert_eq!(src.backend, Some(BackendId::TestHook));
        assert!(!src.found, "not found before any non-black frame");

        // 3 black frames: streak fires on the 3rd -> blacklist + teardown
        assert!(src.sample().await.is_some(), "black frame still sampled");
        assert!(src.sample().await.is_some());
        assert!(src.probe.probing(), "still probing while black (not found)");
        assert!(!src.found);
        assert!(src.sample().await.is_none(), "streak fire tears down");
        let now = std::time::Instant::now();
        assert!(
            src.blacklist.is_blacklisted(BackendId::TestHook, now),
            "hook backend blacklisted after the black streak"
        );
        assert!(src.mode.is_none());
        assert!(!src.found);

        // the "session" now shows content: rewrite the stripe to bright gray —
        // but the backend is blacklisted, so re-probe must SKIP it and return None
        std::fs::write(&raw, solid(200)).unwrap();
        assert!(
            src.sample().await.is_none(),
            "blacklisted backend is skipped even though it would emit bright frames now"
        );
        assert!(src.probe.probing(), "no candidate -> still probing");
        assert!(!src.found, "found only on a non-black frame");

        // wait out the blacklist (1 s) + reprobe interval; the re-probed hook now
        // emits bright frames -> found, re-probing stops, frame is returned
        tokio::time::sleep(Duration::from_millis(1300)).await;
        let f = src
            .sample()
            .await
            .expect("after blacklist expiry the hook is re-probed and yields a frame");
        let lum = crate::color::rel_luminance(f.region_average([0.0, 0.0, 1.0, 1.0]));
        assert!(lum >= BLACK_LUM, "bright frame, lum={lum}");
        assert!(src.found, "found marked on the non-black frame");
        assert!(!src.probe.probing(), "re-probing stops after found");
        assert!(
            !src.blacklist
                .is_blacklisted(BackendId::TestHook, std::time::Instant::now()),
            "blacklist expired"
        );
        // and it keeps sampling afterwards
        assert!(src.sample().await.is_some());

        std::env::remove_var("DS_AMBILIGHT_SCREEN_CMD");
        std::env::remove_var("DS_AMBILIGHT_SCREEN_GEOM");
    }
}
