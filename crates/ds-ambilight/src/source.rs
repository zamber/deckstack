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

/// DS-184 screen-capture backend: grab the bottom stripe of the primary monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenBackend {
    /// wf-recorder on a Wayland (KDE) session.
    WfRecorder,
    /// ffmpeg -f pipewire (Wayland screen share node).
    Pipewire,
    /// ffmpeg -f x11grab (X11 / XWayland).
    X11Grab,
}

/// Pure backend detection, in the required order: wf-recorder (Wayland KDE) ->
/// ffmpeg pipewire -> ffmpeg x11grab (X11). `ffmpeg_inputs` are the demuxer names
/// ffmpeg advertises (from `ffmpeg -demuxers`).
pub fn detect_backend(
    has_wf_recorder: bool,
    wayland_session: bool,
    ffmpeg_inputs: &[String],
    has_display: bool,
) -> Option<ScreenBackend> {
    if has_wf_recorder && wayland_session {
        return Some(ScreenBackend::WfRecorder);
    }
    if wayland_session && ffmpeg_inputs.iter().any(|f| f == "pipewire") {
        return Some(ScreenBackend::Pipewire);
    }
    if ffmpeg_inputs.iter().any(|f| f == "x11grab") && has_display {
        return Some(ScreenBackend::X11Grab);
    }
    None
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
        .unwrap_or(false)
}

fn wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE")
            .map(|v| v == "wayland")
            .unwrap_or(false)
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

fn probe_backend() -> Option<ScreenBackend> {
    let wayland = wayland_session();
    // KDE/Wayland sessions always run XWayland, so when DISPLAY is unset (e.g. a
    // systemd user unit) assume the default :0 — backend_command does the same.
    let has_display = std::env::var_os("DISPLAY").is_some() || wayland;
    detect_backend(
        on_path("wf-recorder"),
        wayland,
        &ffmpeg_demuxers(),
        has_display,
    )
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
    if wayland_session() {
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

/// The full spawn argv for a backend: capture the primary screen and emit the
/// bottom stripe as rawvideo rgb24 on stdout.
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
    }
}

/// DS-184 screen source: a subprocess piping rawvideo rgb24 of the monitor's
/// bottom stripe. The stripe is FACING-oriented, so the pipeline maps band rects
/// with rot 0 for the "screen" frame (see frame_module_rot). Test hook:
/// `DS_AMBILIGHT_SCREEN_CMD` (spawn this instead of the detected backend) and
/// `DS_AMBILIGHT_SCREEN_GEOM` ("WxH" stripe size override).
pub struct ScreenSource {
    cmd: Vec<String>,
    w: u32,
    h: u32,
    child: Option<Child>,
    frame_bytes: usize,
    retry_at: Option<std::time::Instant>,
}

impl ScreenSource {
    pub fn start(cfg: &crate::config::ScreenCfg) -> Result<Self, String> {
        // test/override hook
        if let Ok(cmd) = std::env::var("DS_AMBILIGHT_SCREEN_CMD") {
            let geom = std::env::var("DS_AMBILIGHT_SCREEN_GEOM")
                .ok()
                .and_then(|g| {
                    let (w, h) = g.split_once('x')?;
                    Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))
                })
                .unwrap_or((480, 24));
            let (w, h) = geom;
            return Ok(Self {
                cmd: vec!["sh".into(), "-c".into(), cmd],
                w,
                h,
                child: None,
                frame_bytes: (w as usize) * (h as usize) * 3,
                retry_at: None,
            });
        }
        let backend = probe_backend().ok_or(
            "no screen capture backend found (want wf-recorder on Wayland, else ffmpeg pipewire, else ffmpeg x11grab with DISPLAY)",
        )?;
        let geom = screen_geometry()
            .ok_or("cannot determine primary screen geometry (wlr-randr/xrandr)")?;
        let (_, _, w, h) = geom;
        let (_, hs) = stripe_pixels(h, cfg.stripe);
        let cmd = backend_command(backend, geom, cfg.stripe, cfg.fps);
        Ok(Self {
            cmd,
            w,
            h: hs,
            child: None,
            frame_bytes: (w as usize) * (hs as usize) * 3,
            retry_at: None,
        })
    }

    async fn spawn(&mut self) -> std::io::Result<()> {
        let mut c = Command::new(&self.cmd[0]);
        c.args(&self.cmd[1..])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let child = c.spawn()?;
        self.child = Some(child);
        Ok(())
    }

    /// Read one stripe frame. `None` on EOF/error (respawn with backoff).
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
                    w: self.w,
                    h: self.h,
                    rgb: buf,
                })
            }
            _ => {
                let _ = child.kill().await;
                self.retry_at = Some(std::time::Instant::now() + Duration::from_secs(2));
                None
            }
        }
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
    fn ds184_detect_backend_order() {
        // wf-recorder wins on a Wayland session
        assert_eq!(
            detect_backend(true, true, &inputs(&["x11grab", "pipewire"]), true),
            Some(ScreenBackend::WfRecorder)
        );
        // no wf-recorder -> ffmpeg pipewire on Wayland
        assert_eq!(
            detect_backend(false, true, &inputs(&["x11grab", "pipewire"]), true),
            Some(ScreenBackend::Pipewire)
        );
        // no pipewire demuxer -> x11grab when DISPLAY is set
        assert_eq!(
            detect_backend(false, true, &inputs(&["x11grab"]), true),
            Some(ScreenBackend::X11Grab)
        );
        // x11grab without DISPLAY: nothing
        assert_eq!(
            detect_backend(false, false, &inputs(&["x11grab"]), false),
            None
        );
        // Wayland session but no capture demuxer and no DISPLAY: nothing
        assert_eq!(detect_backend(false, true, &inputs(&["v4l2"]), false), None);
        // X11 session (no wayland): straight to x11grab
        assert_eq!(
            detect_backend(false, false, &inputs(&["x11grab"]), true),
            Some(ScreenBackend::X11Grab)
        );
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
}
