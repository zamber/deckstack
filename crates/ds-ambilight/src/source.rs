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

/// The screen-frames source: one `/preview/ws` connection, `frame` op per target.
pub struct ScreenFrames {
    port: u16,
    token: String,
    ws: Option<PreviewWs>,
    next_id: u64,
    /// Last decoded frame per target (cache so several regions share one poll).
    pub cache: HashMap<String, Frame>,
}

impl ScreenFrames {
    pub fn new(port: u16, token: String) -> Self {
        Self {
            port,
            token,
            ws: None,
            next_id: 1,
            cache: HashMap::new(),
        }
    }

    async fn ensure_ws(&mut self) -> std::io::Result<&mut PreviewWs> {
        if self.ws.is_none() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgb;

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
}
