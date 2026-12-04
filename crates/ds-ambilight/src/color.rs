//! Colour math ported from salon-deck's `deck_screen.py` / `deck_backlight.py`
//! (salon-002-ds112-port): relative luminance, the 24-bin dominant-hue extraction
//! with saturation×value weighting, band brightness (peak luminance, clamped
//! 20..100), screen brightness (15+105·lum, clamped 15..100), and the EMA smoother
//! with jump-snap (alpha, snap when any channel jumps more than 60).

/// One 8-bit sRGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// Relative luminance (Rec. 709) of an 8-bit colour, 0..1 — the weighting
/// `deck_backlight.band_brightness` uses.
pub fn rel_luminance(c: Rgb) -> f64 {
    0.2126 * f64::from(c.0) / 255.0
        + 0.7152 * f64::from(c.1) / 255.0
        + 0.0722 * f64::from(c.2) / 255.0
}

/// `"#rrggbb"` (lowercase) — the `led.color` schema pattern `^#[0-9a-fA-F]{6}$`.
pub fn hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2)
}

/// Parse `"#rrggbb"` (case-insensitive).
pub fn parse_hex(s: &str) -> Option<Rgb> {
    let s = s.strip_prefix('#')?;
    if s.len() != 6 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Rgb(
        ((v >> 16) & 0xff) as u8,
        ((v >> 8) & 0xff) as u8,
        (v & 0xff) as u8,
    ))
}

/// `deck_backlight.band_brightness`: LED brightness from the band's peak relative
/// luminance, clamped 20..100.
pub fn band_brightness(band: &[Rgb]) -> u8 {
    let peak = band
        .iter()
        .map(|c| rel_luminance(*c))
        .fold(0.0_f64, f64::max);
    (20.0 + 80.0 * peak).round().clamp(20.0, 100.0) as u8
}

/// `deck_backlight.screen_target` brightness: `15 + 105·lum`, clamped 15..100.
pub fn screen_brightness(lum: f64) -> u8 {
    (15.0 + 105.0 * lum.clamp(0.0, 1.0))
        .round()
        .clamp(15.0, 100.0) as u8
}

/// DS-187: quantize a backlight brightness onto a step grid (round to the
/// NEAREST step multiple), so capture noise of ±1-2 inside a step band cannot
/// flicker the deck lights. `step` is clamped to >= 1 (step 1 = no quantization).
pub fn quantize_brightness(v: u8, step: u8) -> u8 {
    let s = u16::from(step.max(1));
    let q = (u16::from(v) + s / 2) / s * s;
    q.min(100) as u8
}

/// Mean relative luminance of a pixel set (0..1).
pub fn mean_luminance(px: &[Rgb]) -> f64 {
    if px.is_empty() {
        return 0.0;
    }
    px.iter().map(|c| rel_luminance(*c)).sum::<f64>() / px.len() as f64
}

fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let (r, g, b) = (
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= 1e-9 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let h = if h < 0.0 { h + 360.0 } else { h };
    let s = if max <= 1e-9 { 0.0 } else { d / max };
    (h, s, max)
}

/// `deck_screen.screen_colour`: dominant tint of a pixel set via 24 hue bins weighted
/// by saturation×value (near-neutral pixels skipped), falling back to the mean when
/// the dominant bin plus its neighbours holds < 15% of the total weight. Returns the
/// dominant colour and the mean luminance.
pub fn dominant_color(px: &[Rgb]) -> (Rgb, f64) {
    if px.is_empty() {
        return (Rgb(0, 0, 0), 0.0);
    }
    let n = px.len() as f64;
    let mean = [
        px.iter().map(|c| f64::from(c.0)).sum::<f64>() / n,
        px.iter().map(|c| f64::from(c.1)).sum::<f64>() / n,
        px.iter().map(|c| f64::from(c.2)).sum::<f64>() / n,
    ];
    let lum = 0.2126 * mean[0] / 255.0 + 0.7152 * mean[1] / 255.0 + 0.0722 * mean[2] / 255.0;
    if mean.iter().all(|v| *v < 1.0) {
        return (Rgb(0, 0, 0), 0.0);
    }
    let mut bins = [0.0_f64; 24];
    let mut sums = [[0.0_f64; 3]; 24];
    for c in px {
        let (h, s, v) = rgb_to_hsv(c.0, c.1, c.2);
        if s < 0.05 {
            continue;
        }
        let bi = (h / 360.0 * 24.0) as usize % 24;
        let wt = s * v;
        bins[bi] += wt;
        sums[bi][0] += f64::from(c.0) * wt;
        sums[bi][1] += f64::from(c.1) * wt;
        sums[bi][2] += f64::from(c.2) * wt;
    }
    let total: f64 = bins.iter().sum();
    if total <= 1e-6 {
        return (
            Rgb(
                mean[0].round() as u8,
                mean[1].round() as u8,
                mean[2].round() as u8,
            ),
            lum,
        );
    }
    let dom = (0..24)
        .max_by(|a, b| bins[*a].partial_cmp(&bins[*b]).unwrap())
        .unwrap();
    let idx = [(dom + 23) % 24, dom, (dom + 1) % 24];
    let tw: f64 = idx.iter().map(|i| bins[*i]).sum();
    if tw < 0.15 * total {
        return (
            Rgb(
                mean[0].round() as u8,
                mean[1].round() as u8,
                mean[2].round() as u8,
            ),
            lum,
        );
    }
    let rgb = Rgb(
        (idx.iter().map(|i| sums[*i][0]).sum::<f64>() / tw).round() as u8,
        (idx.iter().map(|i| sums[*i][1]).sum::<f64>() / tw).round() as u8,
        (idx.iter().map(|i| sums[*i][2]).sum::<f64>() / tw).round() as u8,
    );
    (rgb, lum)
}

/// One decoded frame: 8-bit RGB, row-major.
#[derive(Debug, Clone)]
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub rgb: Vec<u8>,
}

impl Frame {
    pub fn pixel(&self, x: u32, y: u32) -> Rgb {
        let i = ((y * self.w + x) * 3) as usize;
        Rgb(self.rgb[i], self.rgb[i + 1], self.rgb[i + 2])
    }

    /// Mean colour of a fractional rectangle `[fx, fy, fw, fh]` (each 0..1 of the
    /// frame), subsampled to at most 64×36 pixels like the python `resize((64,36))`.
    pub fn region_average(&self, rect: [f64; 4]) -> Rgb {
        let px = self.region_pixels(rect, 64, 36);
        if px.is_empty() {
            return Rgb(0, 0, 0);
        }
        let n = px.len() as f64;
        Rgb(
            (px.iter().map(|c| f64::from(c.0)).sum::<f64>() / n).round() as u8,
            (px.iter().map(|c| f64::from(c.1)).sum::<f64>() / n).round() as u8,
            (px.iter().map(|c| f64::from(c.2)).sum::<f64>() / n).round() as u8,
        )
    }

    /// Dominant colour (hue bins) + mean luminance of a fractional rectangle,
    /// downsampled like the python path. Returns `(color, luminance)`.
    pub fn region_dominant(&self, rect: [f64; 4]) -> (Rgb, f64) {
        dominant_color(&self.region_pixels(rect, 64, 36))
    }

    /// Band: the rectangle split into `columns` vertical slices, each averaged
    /// (the python `resize((columns, 1), Image.BOX)` band).
    pub fn region_band(&self, rect: [f64; 4], columns: usize) -> Vec<Rgb> {
        let columns = columns.max(1);
        let (x0, y0, x1, y1) = self.rect_pixels(rect);
        let w = (x1 - x0).max(1);
        let h = (y1 - y0).max(1);
        (0..columns)
            .map(|c| {
                let cx0 = x0 + w * c as u32 / columns as u32;
                let cx1 = x0 + w * (c + 1) as u32 / columns as u32;
                let mut sum = [0u64; 3];
                let mut n = 0u64;
                // subsample rows/cols to keep this cheap at 10 Hz
                let step = ((cx1 - cx0).max(1) as u64 * h as u64 / 4096).max(1) as u32;
                let mut y = y0;
                while y < y1 {
                    let mut x = cx0;
                    while x < cx1 {
                        let p = self.pixel(x, y);
                        sum[0] += u64::from(p.0);
                        sum[1] += u64::from(p.1);
                        sum[2] += u64::from(p.2);
                        n += 1;
                        x += step.max(1);
                    }
                    y += step.max(1);
                }
                match (
                    sum[0].checked_div(n),
                    sum[1].checked_div(n),
                    sum[2].checked_div(n),
                ) {
                    (Some(r), Some(g), Some(b)) => Rgb(r as u8, g as u8, b as u8),
                    _ => Rgb(0, 0, 0),
                }
            })
            .collect()
    }

    fn rect_pixels(&self, rect: [f64; 4]) -> (u32, u32, u32, u32) {
        let clamp01 = |v: f64| v.clamp(0.0, 1.0);
        let fx = clamp01(rect[0]);
        let fy = clamp01(rect[1]);
        let fw = clamp01(rect[2]);
        let fh = clamp01(rect[3]);
        let x0 = (fx * self.w as f64) as u32;
        let y0 = (fy * self.h as f64) as u32;
        let x1 = (((fx + fw) * self.w as f64).ceil() as u32).min(self.w);
        let y1 = (((fy + fh) * self.h as f64).ceil() as u32).min(self.h);
        (
            x0.min(self.w),
            y0.min(self.h),
            x1.max(x0 + 1).min(self.w),
            y1.max(y0 + 1).min(self.h),
        )
    }

    fn region_pixels(&self, rect: [f64; 4], max_w: u32, max_h: u32) -> Vec<Rgb> {
        let (x0, y0, x1, y1) = self.rect_pixels(rect);
        let w = (x1 - x0).max(1);
        let h = (y1 - y0).max(1);
        let sx = (w / max_w.max(1)).max(1);
        let sy = (h / max_h.max(1)).max(1);
        let mut out = Vec::new();
        let mut y = y0;
        while y < y1 {
            let mut x = x0;
            while x < x1 {
                out.push(self.pixel(x, y));
                x += sx;
            }
            y += sy;
        }
        out
    }
}

/// EMA smoother with jump-snap — the port of `deck_screen.BandSampler` /
/// `ScreenSampler`: blend with `alpha`, but snap to the new sample when any channel
/// jumps more than `jump_threshold` (60 in the python code).
#[derive(Debug, Clone)]
pub struct Smoother {
    pub alpha: f64,
    pub jump_threshold: u8,
    last: Option<Vec<Rgb>>,
}

impl Smoother {
    pub fn new(alpha: f64, jump_threshold: u8) -> Self {
        Self {
            alpha: alpha.clamp(0.0, 1.0),
            jump_threshold,
            last: None,
        }
    }

    /// Smooth one sample (a band of colours); returns the smoothed band.
    pub fn sample(&mut self, band: Vec<Rgb>) -> Vec<Rgb> {
        let Some(last) = self.last.clone() else {
            self.last = Some(band.clone());
            return band;
        };
        let jump = band
            .iter()
            .zip(last.iter())
            .map(|(a, b)| {
                a.0.abs_diff(b.0)
                    .max(a.1.abs_diff(b.1))
                    .max(a.2.abs_diff(b.2))
            })
            .max()
            .unwrap_or(0);
        if jump > self.jump_threshold {
            self.last = Some(band.clone());
            return band;
        }
        let a = self.alpha;
        let blended: Vec<Rgb> = band
            .iter()
            .zip(last.iter())
            .map(|(s, l)| {
                Rgb(
                    (f64::from(l.0) * (1.0 - a) + f64::from(s.0) * a).round() as u8,
                    (f64::from(l.1) * (1.0 - a) + f64::from(s.1) * a).round() as u8,
                    (f64::from(l.2) * (1.0 - a) + f64::from(s.2) * a).round() as u8,
                )
            })
            .collect();
        self.last = Some(blended.clone());
        blended
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (u8, u8, u8) {
        let c = v * s;
        let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
        let m = v - c;
        let (r, g, b) = match h as u32 {
            0..=59 => (c, x, 0.0),
            60..=119 => (x, c, 0.0),
            120..=179 => (0.0, c, x),
            180..=239 => (0.0, x, c),
            240..=299 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        (
            ((r + m) * 255.0).round() as u8,
            ((g + m) * 255.0).round() as u8,
            ((b + m) * 255.0).round() as u8,
        )
    }

    fn solid(w: u32, h: u32, c: Rgb) -> Frame {
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for p in rgb.chunks_exact_mut(3) {
            p[0] = c.0;
            p[1] = c.1;
            p[2] = c.2;
        }
        Frame { w, h, rgb }
    }

    /// Encode a frame to JPEG (q90) and decode it back, like the wire path does.
    fn jpeg_roundtrip(f: &Frame) -> Frame {
        let img = image::RgbImage::from_raw(f.w, f.h, f.rgb.clone()).unwrap();
        let mut buf = std::io::Cursor::new(Vec::new());
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 90)
            .encode_image(&image::DynamicImage::ImageRgb8(img))
            .unwrap();
        let decoded = image::load_from_memory(&buf.into_inner())
            .unwrap()
            .to_rgb8();
        Frame {
            w: decoded.width(),
            h: decoded.height(),
            rgb: decoded.into_raw(),
        }
    }

    #[test]
    fn hex_roundtrip_and_parse() {
        assert_eq!(hex(Rgb(0x33, 0x66, 0xff)), "#3366ff");
        assert_eq!(parse_hex("#3366FF"), Some(Rgb(0x33, 0x66, 0xff)));
        assert_eq!(parse_hex("#fff"), None);
        assert_eq!(parse_hex("3366ff"), None);
        assert_eq!(parse_hex("#12345g"), None);
    }

    #[test]
    fn luminance_and_brightness_clamps() {
        assert!((rel_luminance(Rgb(255, 255, 255)) - 1.0).abs() < 1e-9);
        assert!(rel_luminance(Rgb(0, 0, 0)) == 0.0);
        assert_eq!(band_brightness(&[Rgb(0, 0, 0)]), 20);
        assert_eq!(band_brightness(&[Rgb(255, 255, 255)]), 100);
        assert_eq!(screen_brightness(0.0), 15);
        assert_eq!(screen_brightness(1.0), 100);
        assert_eq!(screen_brightness(0.5), 68);
    }

    #[test]
    fn solid_color_survives_jpeg_and_extraction() {
        let f = jpeg_roundtrip(&solid(480, 272, Rgb(0x33, 0x66, 0xff)));
        let avg = f.region_average([0.0, 0.0, 1.0, 1.0]);
        assert!(avg.0.abs_diff(0x33) <= 6, "{avg:?}");
        assert!(avg.1.abs_diff(0x66) <= 6, "{avg:?}");
        assert!(avg.2.abs_diff(0xff) <= 6, "{avg:?}");
        let (dom, lum) = f.region_dominant([0.0, 0.0, 1.0, 1.0]);
        assert!(dom.2 > 200 && dom.0 < 80, "{dom:?}");
        assert!(lum > 0.35 && lum < 0.55, "{lum}");
    }

    #[test]
    fn band_columns_split_left_right() {
        // left half red, right half blue
        let mut f = solid(480, 272, Rgb(255, 0, 0));
        for y in 0..f.h {
            for x in 240..f.w {
                let i = ((y * f.w + x) * 3) as usize;
                f.rgb[i] = 0;
                f.rgb[i + 1] = 0;
                f.rgb[i + 2] = 255;
            }
        }
        let band = f.region_band([0.0, 0.0, 1.0, 1.0], 4);
        assert_eq!(band.len(), 4);
        assert!(band[0].0 > 200 && band[0].2 < 60, "{:?}", band[0]);
        assert!(band[3].2 > 200 && band[3].0 < 60, "{:?}", band[3]);
        // average of the whole frame is purple-ish
        let avg = f.region_average([0.0, 0.0, 1.0, 1.0]);
        assert!(avg.0 > 90 && avg.2 > 90 && avg.1 < 60, "{avg:?}");
    }

    #[test]
    fn region_rect_is_fractional_and_clamped() {
        let f = solid(100, 50, Rgb(10, 20, 30));
        assert_eq!(f.region_average([0.0, 0.0, 0.5, 1.0]), Rgb(10, 20, 30));
        // out-of-range rect clamps instead of panicking
        let _ = f.region_average([0.9, 0.9, 5.0, 5.0]);
        let _ = f.region_band([-1.0, -1.0, 3.0, 3.0], 5);
    }

    #[test]
    fn dominant_color_prefers_saturated_hue_over_grey() {
        // 80% grey + 20% saturated red: hue bin path must win (>=15% weight)
        let mut px: Vec<Rgb> = (0..80).map(|_| Rgb(120, 120, 120)).collect();
        px.extend((0..20).map(|_| Rgb(255, 0, 0)));
        let (dom, _) = dominant_color(&px);
        assert!(dom.0 > 200 && dom.1 < 80 && dom.2 < 80, "{dom:?}");
        // 24 distinct saturated hues spread over all bins: dominant bin + neighbours
        // < 15% of the total weight -> falls back to the mean (python behaviour)
        let mut px2: Vec<Rgb> = (0..24)
            .map(|i| {
                let h = (i as f64 + 0.5) * 15.0; // bin centres: one pixel per hue bin
                let (r, g, b) = hsv_to_rgb(h, 1.0, 1.0);
                Rgb(r, g, b)
            })
            .collect();
        px2.extend((0..76).map(|_| Rgb(120, 120, 120))); // grey is skipped (s < 0.05)
        let (dom2, _) = dominant_color(&px2);
        // mean of the 24 hue pixels is roughly (128,128,128)-ish; no saturated hue wins
        assert!(
            dom2.0.abs_diff(dom2.1) <= 40 && dom2.1.abs_diff(dom2.2) <= 40,
            "{dom2:?}"
        );
    }

    #[test]
    fn ds187_quantize_brightness_rounds_to_step() {
        // round to nearest multiple of 5: 55..57 -> 55, 58..62 -> 60
        assert_eq!(quantize_brightness(57, 5), 55);
        assert_eq!(quantize_brightness(55, 5), 55);
        assert_eq!(quantize_brightness(58, 5), 60);
        assert_eq!(quantize_brightness(59, 5), 60);
        assert_eq!(quantize_brightness(60, 5), 60);
        assert_eq!(quantize_brightness(18, 5), 20);
        assert_eq!(quantize_brightness(100, 5), 100);
        assert_eq!(quantize_brightness(99, 5), 100, "rounds up, clamped to 100");
        assert_eq!(quantize_brightness(57, 1), 57, "step 1 = no quantization");
        assert_eq!(quantize_brightness(57, 0), 57, "step clamped to >= 1");
    }

    #[test]
    fn smoother_blends_then_snaps_on_jump() {
        let mut s = Smoother::new(0.35, 60);
        let first = s.sample(vec![Rgb(100, 100, 100)]);
        assert_eq!(first, vec![Rgb(100, 100, 100)]);
        // small change: blended toward the new value
        let b = s.sample(vec![Rgb(110, 100, 100)]);
        assert_eq!(b, vec![Rgb(104, 100, 100)]); // 100*0.65 + 110*0.35 = 103.5 -> 104
                                                 // jump > 60: snap
        let j = s.sample(vec![Rgb(255, 0, 0)]);
        assert_eq!(j, vec![Rgb(255, 0, 0)]);
    }
}
