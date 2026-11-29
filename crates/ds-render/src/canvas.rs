//! The CPU canvas: composes the keys panel (480×272) and the dial (240×240) frames
//! from [`ContentState`]. Pure Rust + the `image` crate — no GPU, no external fonts.
//!
//! Panel layout matches the daemon's device encoding (`docs/contracts/streaming.md` §1,
//! `state.md` §3): 15 key windows of 72×72 at x = 5,104,203,303,402 / y = 1,101,199 on
//! a 480×272 panel.

use crate::content::{parse_hex, ContentState, Visual};
use crate::font::{draw_text, text_width};

/// Keys-panel size (M4315, `02 35`).
pub const PANEL_W: usize = 480;
pub const PANEL_H: usize = 272;
/// Dial screen size (M131E, `02 45`).
pub const DIAL_SIZE: usize = 240;

/// Key-window top-left corners, row-major (the daemon's panel layout).
pub const KEY_WIN_X: [usize; 5] = [5, 104, 203, 303, 402];
pub const KEY_WIN_Y: [usize; 3] = [1, 101, 199];
pub const KEY_TILE: usize = 72;

/// An RGBA8 canvas.
pub struct CpuCanvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl CpuCanvas {
    pub fn new(w: usize, h: usize, bg: [u8; 3]) -> Self {
        let mut px = vec![0u8; w * h * 4];
        for p in px.chunks_exact_mut(4) {
            p[0] = bg[0];
            p[1] = bg[1];
            p[2] = bg[2];
            p[3] = 255;
        }
        Self { w, h, px }
    }

    pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, rgb: [u8; 3]) {
        for yy in y..(y + h).min(self.h) {
            for xx in x..(x + w).min(self.w) {
                let i = (yy * self.w + xx) * 4;
                self.px[i] = rgb[0];
                self.px[i + 1] = rgb[1];
                self.px[i + 2] = rgb[2];
                self.px[i + 3] = 255;
            }
        }
    }

    /// Blit a decoded RGB image fitted (nearest-neighbour stretch) into a rect.
    pub fn blit_rgb(&mut self, img: &image::RgbImage, x: usize, y: usize, w: usize, h: usize) {
        let (iw, ih) = (img.width() as usize, img.height() as usize);
        if iw == 0 || ih == 0 {
            return;
        }
        for yy in 0..h {
            for xx in 0..w {
                let sx = xx * iw / w;
                let sy = yy * ih / h;
                let p = img.get_pixel(sx as u32, sy as u32);
                let dx = x + xx;
                let dy = y + yy;
                if dx < self.w && dy < self.h {
                    let i = (dy * self.w + dx) * 4;
                    self.px[i] = p[0];
                    self.px[i + 1] = p[1];
                    self.px[i + 2] = p[2];
                    self.px[i + 3] = 255;
                }
            }
        }
    }

    /// Draw one visual into a rect (colour fill / file image / icon glyph box / text).
    pub fn draw_visual(&mut self, vis: &Visual, x: usize, y: usize, w: usize, h: usize) {
        match vis {
            Visual::Color(c) => self.fill_rect(x, y, w, h, parse_hex(c).unwrap_or([0, 0, 0])),
            Visual::File(path) => {
                if let Ok(img) = image::open(path) {
                    let rgb = img.to_rgb8();
                    self.blit_rgb(&rgb, x, y, w, h);
                } else {
                    self.fill_rect(x, y, w, h, [24, 24, 32]);
                }
            }
            Visual::Icon(name) => {
                // prototype: a glyph box stands in for the tabler icon
                self.fill_rect(x, y, w, h, [16, 16, 24]);
                let label = name.rsplit(':').next().unwrap_or(name);
                let ch = label.chars().next().unwrap_or('?');
                let mut g = [0u8; 7 * 5];
                let _ = &mut g;
                let scale = (w / 12).max(1);
                let gw = text_width(&ch.to_string(), scale);
                let gh = 7 * scale;
                draw_text(
                    &mut self.px,
                    (self.w, self.h),
                    (x + (w - gw) / 2, y + (h - gh) / 2),
                    &ch.to_string(),
                    scale,
                    [220, 220, 230],
                );
            }
            Visual::Text { value, fg, bg } => {
                let bgc = bg.as_deref().and_then(parse_hex).unwrap_or([8, 8, 12]);
                self.fill_rect(x, y, w, h, bgc);
                let fgc = fg.as_deref().and_then(parse_hex).unwrap_or([235, 235, 240]);
                let scale = (h / 12).max(1);
                let tw = text_width(value, scale);
                let tx = x + (w.saturating_sub(tw)) / 2;
                let ty = y + (h.saturating_sub(7 * scale)) / 2;
                draw_text(&mut self.px, (self.w, self.h), (tx, ty), value, scale, fgc);
            }
            Visual::Frame => self.fill_rect(x, y, w, h, [10, 10, 14]),
            Visual::Colors(_) => self.fill_rect(x, y, w, h, [10, 10, 14]),
        }
    }

    /// Compose the keys panel (480×272) from content state.
    pub fn compose_panel(c: &ContentState) -> Self {
        let mut cv = CpuCanvas::new(PANEL_W, PANEL_H, [6, 6, 9]);
        // panel-wide visual: color fills the whole panel, colors fills per-key windows
        match &c.panel {
            Some(Visual::Color(col)) => {
                let rgb = parse_hex(col).unwrap_or([6, 6, 9]);
                cv.fill_rect(0, 0, PANEL_W, PANEL_H, rgb);
            }
            Some(Visual::Colors(cols)) => {
                for i in 0..15 {
                    if let Some(col) = cols.get(i) {
                        let rgb = parse_hex(col).unwrap_or([0, 0, 0]);
                        cv.fill_rect(KEY_WIN_X[i % 5], KEY_WIN_Y[i / 5], KEY_TILE, KEY_TILE, rgb);
                    }
                }
            }
            Some(other) => cv.draw_visual(other, 0, 0, PANEL_W, PANEL_H),
            None => {}
        }
        // per-key visuals + labels
        for i in 0..15 {
            let kc = &c.keys[i];
            let (x, y) = (KEY_WIN_X[i % 5], KEY_WIN_Y[i / 5]);
            if let Some(vis) = &kc.image {
                if !matches!(vis, Visual::Colors(_)) {
                    cv.draw_visual(vis, x, y, KEY_TILE, KEY_TILE);
                }
            }
            if let Some(label) = &kc.label {
                if !label.is_empty() {
                    let scale = 2;
                    let tw = text_width(label, scale);
                    let tx = x + (KEY_TILE.saturating_sub(tw)) / 2;
                    draw_text(
                        &mut cv.px,
                        (cv.w, cv.h),
                        (tx, y + KEY_TILE - 18),
                        label,
                        scale,
                        [240, 240, 245],
                    );
                }
            }
        }
        cv
    }

    /// Compose the dial screen (240×240) from content state.
    pub fn compose_dial(c: &ContentState) -> Self {
        let mut cv = CpuCanvas::new(DIAL_SIZE, DIAL_SIZE, [8, 8, 12]);
        if let Some(vis) = &c.dial.image {
            cv.draw_visual(vis, 0, 0, DIAL_SIZE, DIAL_SIZE);
        }
        if let Some(label) = &c.dial.label {
            if !label.is_empty() {
                let scale = 3;
                let tw = text_width(label, scale);
                let tx = (DIAL_SIZE.saturating_sub(tw)) / 2;
                draw_text(
                    &mut cv.px,
                    (cv.w, cv.h),
                    (tx, DIAL_SIZE - 34),
                    label,
                    scale,
                    [240, 240, 245],
                );
            }
        }
        cv
    }

    /// Encode the canvas as PNG wire bytes (the DSF1 payload; the daemon re-encodes to
    /// device JPEG).
    pub fn to_png(&self) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(
            image::RgbaImage::from_raw(self.w as u32, self.h as u32, self.px.clone()).unwrap(),
        )
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("png encode of an in-memory canvas cannot fail");
        out.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_content() -> ContentState {
        ContentState::from_controls(&json!({
            "panel": {"image": {"kind": "color", "value": "#101018"}},
            "keys": {
                "0": {"image": {"kind": "color", "value": "#ff8800"}, "label": "A"},
                "7": {"image": {"kind": "text", "value": "OK", "fg": "#00ff00", "bg": "#001100"}}
            },
            "dial": {"image": {"kind": "color", "value": "#000033"}, "label": "Menu"}
        }))
    }

    #[test]
    fn panel_compose_draws_key_tiles_and_labels() {
        let cv = CpuCanvas::compose_panel(&sample_content());
        assert_eq!((cv.w, cv.h), (PANEL_W, PANEL_H));
        // key 0 window is the #ff8800 tile
        let i = (KEY_WIN_Y[0] + 30) * PANEL_W + KEY_WIN_X[0] + 30;
        assert_eq!(&cv.px[i * 4..i * 4 + 3], &[0xff, 0x88, 0x00]);
        // panel background between keys
        let b = (50 * PANEL_W + 300) * 4;
        assert_eq!(&cv.px[b..b + 3], &[0x10, 0x10, 0x18]);
        // key 7 text tile: bg #001100 somewhere in its window
        let j = (KEY_WIN_Y[1] + 60) * PANEL_W + KEY_WIN_X[2] + 10; // key 7 = row 1, col 2
        let px = &cv.px[j * 4..j * 4 + 3];
        assert!(
            px[1] >= 0x11 || px == &[0x00, 0x11, 0x00][..] || px[0] == 0x00,
            "{px:?}"
        );
        // label pixels of key 0 ("A") are lit near the bottom of its window
        let mut lit = 0;
        for yy in KEY_WIN_Y[0] + KEY_TILE - 18..KEY_WIN_Y[0] + KEY_TILE {
            for xx in KEY_WIN_X[0]..KEY_WIN_X[0] + KEY_TILE {
                let p = &cv.px[(yy * PANEL_W + xx) * 4..(yy * PANEL_W + xx) * 4 + 3];
                if p[0] > 200 && p[1] > 200 {
                    lit += 1;
                }
            }
        }
        assert!(lit > 5, "label lit {lit} px");
    }

    #[test]
    fn colors_bulk_visual_fills_each_key_window() {
        let mut cols = Vec::new();
        for i in 0..15 {
            cols.push(format!("#{:02x}0000", 0x10 + i));
        }
        let cs = ContentState::from_controls(&json!({
            "panel": {"image": {"kind": "colors", "value": cols}}
        }));
        let cv = CpuCanvas::compose_panel(&cs);
        for i in 0..15 {
            let p = (KEY_WIN_Y[i / 5] + 36) * PANEL_W + KEY_WIN_X[i % 5] + 36;
            assert_eq!(cv.px[p * 4], 0x10 + i as u8, "key {i} window colour");
        }
    }

    #[test]
    fn dial_compose_and_png_roundtrip() {
        let cv = CpuCanvas::compose_dial(&sample_content());
        assert_eq!((cv.w, cv.h), (DIAL_SIZE, DIAL_SIZE));
        let png = cv.to_png();
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!((decoded.width(), decoded.height()), (240, 240));
        // dial bg #000033 visible in a corner
        let p = decoded.get_pixel(2, 2);
        assert_eq!((p[0], p[1], p[2]), (0, 0, 0x33));
    }

    #[test]
    fn file_visual_blits_an_image() {
        // write a small red PNG to a temp file and use it as a key image
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("k.png");
        let img = image::RgbImage::from_fn(8, 8, |_, _| image::Rgb([200u8, 10, 10]));
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&p, buf.into_inner()).unwrap();
        let cs = ContentState::from_controls(&json!({
            "keys": {"1": {"image": {"kind": "file", "path": p.to_str().unwrap()}}}
        }));
        let cv = CpuCanvas::compose_panel(&cs);
        let q = (KEY_WIN_Y[0] + 36) * PANEL_W + KEY_WIN_X[1] + 36;
        assert_eq!(&cv.px[q * 4..q * 4 + 3], &[200, 10, 10]);
    }
}
