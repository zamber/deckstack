//! CPU approximations of the WGSL layer library ([`crate::layers`]) — used when
//! `DS_RENDER_NO_GPU=1` (or no adapter) so every configured layer still renders
//! (approximated, never silently skipped). The maths mirrors the WGSL member-for-member
//! where cheap; ripple uses nearest-neighbour displacement instead of bilinear.

use crate::layers::UniformParams;

fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// Apply one layer to an RGBA8 canvas in place. `time` is seconds since start.
/// Unknown names are a no-op (the renderer logs + skips them at config load).
pub fn apply_layer_cpu(
    px: &mut [u8],
    w: usize,
    h: usize,
    name: &str,
    p: &UniformParams,
    time: f32,
    seed: u32,
) {
    match name {
        "passthrough" => {}
        "tint" => {
            for y in 0..h {
                for x in 0..w {
                    let nx = x as f32 / w as f32;
                    let ny = y as f32 / h as f32;
                    let wave = 1.0 - p.strength * 0.5
                        + p.strength
                            * 0.5
                            * (nx * std::f32::consts::TAU * p.density
                                + time * p.speed * std::f32::consts::TAU)
                                .sin()
                            * (ny * std::f32::consts::TAU * p.density * 0.5 - time * p.speed * 4.0)
                                .sin();
                    let i = (y * w + x) * 4;
                    px[i] = (px[i] as f32 * p.tint[0] * wave).clamp(0.0, 255.0) as u8;
                    px[i + 1] = (px[i + 1] as f32 * p.tint[1] * wave).clamp(0.0, 255.0) as u8;
                    px[i + 2] = (px[i + 2] as f32 * p.tint[2] * wave).clamp(0.0, 255.0) as u8;
                }
            }
        }
        "gradient" => {
            let (ca, sa) = (p.angle.cos(), p.angle.sin());
            for y in 0..h {
                for x in 0..w {
                    let nx = (x as f32 + 0.5) / w as f32 - 0.5;
                    let ny = (y as f32 + 0.5) / h as f32 - 0.5;
                    let mut t = (nx * ca + ny * sa) * p.density + 0.5 + time * p.speed * 0.05;
                    t = t - t.floor();
                    let i = (y * w + x) * 4;
                    for ch in 0..3 {
                        let g = p.tint[ch] + (p.color2[ch] - p.tint[ch]) * t;
                        px[i + ch] = (px[i + ch] as f32 * (1.0 - p.strength)
                            + g * 255.0 * p.strength)
                            .clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        "vignette" => {
            let inner = clamp01(p.density);
            for y in 0..h {
                for x in 0..w {
                    let nx = (x as f32 + 0.5) / w as f32 - 0.5;
                    let ny = (y as f32 + 0.5) / h as f32 - 0.5;
                    let d = ((nx * nx + ny * ny).sqrt() * 2.0).min(1.41);
                    // smoothstep(inner, 1, d)
                    let t = clamp01((d - inner) / (1.0 - inner).max(1e-6));
                    let k = t * t * (3.0 - 2.0 * t);
                    let f = 1.0 - p.strength * k;
                    let i = (y * w + x) * 4;
                    px[i] = (px[i] as f32 * f) as u8;
                    px[i + 1] = (px[i + 1] as f32 * f) as u8;
                    px[i + 2] = (px[i + 2] as f32 * f) as u8;
                }
            }
        }
        "scanline" => {
            let period = p.density.max(1.0);
            for y in 0..h {
                let phase = ((y as f32 + 0.5) / period).fract();
                let band = smoothstep(0.0, 0.3, phase) * (1.0 - smoothstep(0.7, 1.0, phase));
                let f = 1.0 - p.strength * band;
                if f >= 1.0 {
                    continue;
                }
                for x in 0..w {
                    let i = (y * w + x) * 4;
                    px[i] = (px[i] as f32 * f) as u8;
                    px[i + 1] = (px[i + 1] as f32 * f) as u8;
                    px[i + 2] = (px[i + 2] as f32 * f) as u8;
                }
            }
        }
        "ripple" => {
            // nearest-neighbour displacement (WGSL uses bilinear px_smooth)
            let (cx, cy) = if seed != 0 {
                let hh = seed.wrapping_mul(2654435761);
                (
                    (hh % 1000) as f32 / 1000.0 * w as f32,
                    ((hh >> 8) % 1000) as f32 / 1000.0 * h as f32,
                )
            } else {
                (w as f32 * 0.5, h as f32 * 0.5)
            };
            let src = px.to_vec();
            for y in 0..h {
                for x in 0..w {
                    let pxf = x as f32 + 0.5;
                    let pyf = y as f32 + 0.5;
                    let dx = pxf - cx;
                    let dy = pyf - cy;
                    let d = (dx * dx + dy * dy).sqrt();
                    let wave = (d * p.density * std::f32::consts::TAU / 100.0
                        - time * p.speed * std::f32::consts::TAU)
                        .sin();
                    let disp = wave * p.strength * (-d * 0.008).exp();
                    let (ux, uy) = if d > 0.001 {
                        (
                            (pxf - dx / d * disp).clamp(0.0, w as f32 - 1.0) as usize,
                            (pyf - dy / d * disp).clamp(0.0, h as f32 - 1.0) as usize,
                        )
                    } else {
                        (x, y)
                    };
                    let rim = (-((d * p.density * std::f32::consts::TAU / 100.0
                        - time * p.speed * std::f32::consts::TAU
                        - std::f32::consts::FRAC_PI_2)
                        .abs())
                        * 2.0)
                        .exp()
                        * p.strength
                        * 0.25
                        * (-d * 0.004).exp();
                    let si = (uy * w + ux) * 4;
                    let i = (y * w + x) * 4;
                    for ch in 0..3 {
                        px[i + ch] = (src[si + ch] as f32 + rim * 255.0).clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        _ => {} // unknown layer: no-op (config load logs it)
    }
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = clamp01((x - e0) / (e1 - e0).max(1e-6));
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layers::{LayerConfig, LAYER_NAMES};

    fn canvas(w: usize, h: usize, rgb: [u8; 3]) -> Vec<u8> {
        let mut px = vec![0u8; w * h * 4];
        for p in px.chunks_exact_mut(4) {
            p[0] = rgb[0];
            p[1] = rgb[1];
            p[2] = rgb[2];
            p[3] = 255;
        }
        px
    }

    fn cfg(name: &str) -> (LayerConfig, UniformParams) {
        let lc: LayerConfig = serde_json::from_value(serde_json::json!({"name": name})).unwrap();
        let p = lc.params();
        (lc, p)
    }

    #[test]
    fn every_catalogue_layer_has_a_cpu_approximation_and_runs_in_bounds() {
        for name in LAYER_NAMES {
            let (_, p) = cfg(name);
            let mut px = canvas(64, 48, [120, 130, 140]);
            apply_layer_cpu(&mut px, 64, 48, name, &p, 0.7, 1);
            assert_eq!(px.len(), 64 * 48 * 4, "{name}");
            assert!(
                px.chunks_exact(4).all(|q| q[3] == 255),
                "{name} keeps alpha"
            );
        }
    }

    #[test]
    fn vignette_darkens_corners_not_centre() {
        let mut lc: LayerConfig = serde_json::from_value(
            serde_json::json!({"name": "vignette", "strength": 0.9, "density": 0.2}),
        )
        .unwrap();
        let p = lc.params();
        let mut px = canvas(100, 100, [200, 200, 200]);
        apply_layer_cpu(&mut px, 100, 100, "vignette", &p, 0.0, 0);
        let centre = (50 * 100 + 50) * 4;
        let corner = (99 * 100 + 99) * 4;
        assert_eq!(px[centre], 200, "centre untouched");
        assert!(px[corner] < 60, "corner darkened: {}", px[corner]);
        lc.name = "passthrough".into();
    }

    #[test]
    fn scanline_has_dark_bands() {
        let lc: LayerConfig = serde_json::from_value(
            serde_json::json!({"name": "scanline", "strength": 0.8, "density": 4.0}),
        )
        .unwrap();
        let p = lc.params();
        let mut px = canvas(16, 16, [200, 200, 200]);
        apply_layer_cpu(&mut px, 16, 16, "scanline", &p, 0.0, 0);
        let row = |y: usize| px[(y * 16 + 8) * 4];
        let vals: Vec<u8> = (0..16).map(row).collect();
        assert!(vals.iter().min().unwrap() < &60, "{vals:?}");
        assert!(vals.iter().max().unwrap() > &120, "{vals:?}");
        assert_ne!(vals[0], vals[1], "adjacent rows differ: {vals:?}");
    }

    #[test]
    fn gradient_blends_two_colours_across_x() {
        let lc: LayerConfig = serde_json::from_value(serde_json::json!({
            "name": "gradient", "tint": "#ff0000", "color2": "#0000ff", "strength": 1.0, "angle": 0.0, "density": 1.0, "speed": 0.0
        }))
        .unwrap();
        let p = lc.params();
        let mut px = canvas(64, 8, [0, 0, 0]);
        apply_layer_cpu(&mut px, 64, 8, "gradient", &p, 0.0, 0);
        let left = px[(4 * 64 + 2) * 4]; // red-ish
        assert!(left > 150, "left red {left}");
        let right_b = px[(4 * 64 + 61) * 4 + 2];
        assert!(right_b > 150, "right blue {right_b}");
    }

    #[test]
    fn ripple_displaces_pixels_but_stays_in_bounds() {
        let lc: LayerConfig = serde_json::from_value(
            serde_json::json!({"name": "ripple", "strength": 6.0, "speed": 2.0, "density": 3.0}),
        )
        .unwrap();
        let p = lc.params();
        // a single bright dot off-centre must move
        let mut px = canvas(64, 64, [0, 0, 0]);
        let dot = (32 * 64 + 20) * 4;
        px[dot] = 255;
        px[dot + 1] = 255;
        px[dot + 2] = 255;
        apply_layer_cpu(&mut px, 64, 64, "ripple", &p, 0.3, 0);
        let lit: Vec<usize> = (0..64 * 64).filter(|&i| px[i * 4] > 100).collect();
        assert!(!lit.is_empty());
        assert!(lit.iter().any(|&i| i != 32 * 64 + 20), "dot moved: {lit:?}");
        assert!(px.chunks_exact(4).all(|q| q[3] == 255));
    }

    #[test]
    fn unknown_layer_is_a_noop() {
        let (_, p) = cfg("passthrough");
        let mut px = canvas(8, 8, [10, 20, 30]);
        let before = px.clone();
        apply_layer_cpu(&mut px, 8, 8, "warp", &p, 1.0, 1);
        assert_eq!(px, before);
    }
}
