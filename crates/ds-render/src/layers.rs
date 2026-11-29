//! The WGSL shader layer library — layers as **data**, like hubdeck's `engine/gpu.rs`:
//! each layer is a complete WGSL module with the same bindings (binding 0 `Frame`
//! uniform, 1 `src` read storage, 2 `dst` read-write storage) and one compute entry
//! point `over` dispatched over the canvas.
//!
//! Catalogue (config `layers: [{"name": "…", …}]`, resolved by [`layer_wgsl`]):
//!
//! | layer | effect | params |
//! |---|---|---|
//! | `passthrough` | copy src→dst (minimal GPU round trip) | — |
//! | `tint` | colour wave: multiply by `tint`, modulated by a travelling sine | `tint`, `strength`, `speed`, `density` |
//! | `gradient` | linear gradient `tint`→`color2` along `angle`, blended over the frame | `tint`, `color2`, `angle`, `density`, `strength` |
//! | `vignette` | darken toward the edges (radial falloff) | `strength` (amount), `density` (inner radius fraction) |
//! | `scanline` | CRT scanlines, one dark band per `density` pixels | `strength`, `density` (period px) |
//! | `ripple` | concentric rings from the centre displace the picture (bilinear sample) + bright rim | `strength`, `speed`, `density`, `seed` (centre pick) |
//!
//! The same maths is implemented on the CPU in [`crate::cpu_layers`] so
//! `DS_RENDER_NO_GPU=1` renders an approximation of every layer (never silently skips).

use serde::{Deserialize, Serialize};

/// The bindings every layer gets (hubdeck `gpu.rs` binding model). `Frame` mirrors
/// [`crate::gpu::Frame`] member-for-member (76 B, bound as 80 B — WGSL rounds uniform
/// structs up to 16 B).
pub const PRELUDE: &str = r#"
struct Frame {
    size: vec2<u32>,
    time: f32,
    dt: f32,
    tint: vec4<f32>,
    color2: vec4<f32>,
    strength: f32,
    speed: f32,
    density: f32,
    wind: f32,
    angle: f32,
    seed: u32,
    pad: u32,
}
@group(0) @binding(0) var<uniform> f: Frame;
@group(0) @binding(1) var<storage, read> src: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst: array<u32>;

fn px(x: u32, y: u32) -> vec4<f32> {
    return unpack4x8unorm(src[y * f.size.x + x]);
}
fn put(p: vec2<u32>, c: vec4<f32>) {
    dst[p.y * f.size.x + p.x] = pack4x8unorm(clamp(c, vec4<f32>(0.0), vec4<f32>(1.0)));
}
// bilinear sample with clamped edges (ripple displacement)
fn px_smooth(p: vec2<f32>) -> vec4<f32> {
    let x0 = clamp(i32(p.x) - 0, 0, i32(f.size.x) - 1);
    let y0 = clamp(i32(p.y) - 0, 0, i32(f.size.y) - 1);
    let x1 = min(x0 + 1, i32(f.size.x) - 1);
    let y1 = min(y0 + 1, i32(f.size.y) - 1);
    let fx = clamp(p.x - floor(p.x), 0.0, 1.0);
    let fy = clamp(p.y - floor(p.y), 0.0, 1.0);
    let a = px(u32(x0), u32(y0));
    let b = px(u32(x1), u32(y0));
    let c = px(u32(x0), u32(y1));
    let d = px(u32(x1), u32(y1));
    return mix(mix(a, b, fx), mix(c, d, fx), fy);
}
"#;

/// Layer `passthrough`: copies src to dst unchanged (the minimal GPU round trip).
pub const LAYER_PASSTHROUGH: &str = r#"
@compute @workgroup_size(16, 16)
fn over(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= f.size.x || id.y >= f.size.y) { return; }
    put(id.xy, px(id.x, id.y));
}
"#;

/// Layer `tint`: multiplies the frame by `f.tint`, modulated by a travelling sine wave
/// (`strength`, `speed`, `density`, `time`) — the gpu.rs-style "living deck" effect.
pub const LAYER_TINT: &str = r#"
@compute @workgroup_size(16, 16)
fn over(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= f.size.x || id.y >= f.size.y) { return; }
    let p = vec2<f32>(id.xy) / vec2<f32>(f32(f.size.x), f32(f.size.y));
    let wave = 1.0 - f.strength * 0.5
        + f.strength * 0.5 * sin(p.x * 6.2831 * f.density + f.time * f.speed * 6.2831)
                      * sin(p.y * 6.2831 * f.density * 0.5 - f.time * f.speed * 4.0);
    let c = px(id.x, id.y);
    put(id.xy, vec4<f32>(c.rgb * f.tint.rgb * wave, c.a));
}
"#;

/// Layer `gradient`: a linear gradient from `tint` to `color2` along `angle` (radians),
/// repeated `density` times across the diagonal, blended over the frame by `strength`.
pub const LAYER_GRADIENT: &str = r#"
@compute @workgroup_size(16, 16)
fn over(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= f.size.x || id.y >= f.size.y) { return; }
    let p = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(f32(f.size.x), f32(f.size.y)) - 0.5;
    let dir = vec2<f32>(cos(f.angle), sin(f.angle));
    let t = fract(dot(p, dir) * f.density + 0.5 + f.time * f.speed * 0.05);
    let g = mix(f.tint.rgb, f.color2.rgb, t);
    let c = px(id.x, id.y);
    put(id.xy, vec4<f32>(mix(c.rgb, g, f.strength), c.a));
}
"#;

/// Layer `vignette`: radial darkening toward the edges. `density` is the inner radius
/// (fraction of half-diagonal) inside which nothing changes; `strength` is the max
/// darkening at the corners.
pub const LAYER_VIGNETTE: &str = r#"
@compute @workgroup_size(16, 16)
fn over(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= f.size.x || id.y >= f.size.y) { return; }
    let p = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(f32(f.size.x), f32(f.size.y)) - 0.5;
    let d = length(p) * 2.0; // 0 centre .. ~1.41 corners
    let inner = clamp(f.density, 0.0, 1.0);
    let k = smoothstep(inner, 1.0, d);
    let c = px(id.x, id.y);
    put(id.xy, vec4<f32>(c.rgb * (1.0 - f.strength * k), c.a));
}
"#;

/// Layer `scanline`: CRT scanlines — one darkened band every `density` pixels
/// vertically, `strength` deep.
pub const LAYER_SCANLINE: &str = r#"
@compute @workgroup_size(16, 16)
fn over(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= f.size.x || id.y >= f.size.y) { return; }
    let period = max(f.density, 1.0);
    let phase = fract((f32(id.y) + 0.5) / period);
    let band = smoothstep(0.0, 0.3, phase) * (1.0 - smoothstep(0.7, 1.0, phase));
    let c = px(id.x, id.y);
    put(id.xy, vec4<f32>(c.rgb * (1.0 - f.strength * band), c.a));
}
"#;

/// Layer `ripple`: concentric rings expanding from a centre displace the picture
/// (bilinear re-sample) and add a faint bright rim — a small shockwave field.
/// `density` = waves per 100 px, `speed` = rings/s, `strength` = displacement px at
/// the wavefront, `seed` picks the centre (0 = canvas centre).
pub const LAYER_RIPPLE: &str = r#"
@compute @workgroup_size(16, 16)
fn over(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= f.size.x || id.y >= f.size.y) { return; }
    let size = vec2<f32>(f32(f.size.x), f32(f.size.y));
    var centre = size * 0.5;
    if (f.seed != 0u) {
        let h = f.seed * 2654435761u;
        centre = vec2<f32>(f32(h % 1000u) / 1000.0, f32((h >> 8u) % 1000u) / 1000.0) * size;
    }
    let p = vec2<f32>(id.xy) + 0.5;
    let to = p - centre;
    let d = length(to);
    let wave = sin(d * f.density * 0.06283 - f.time * f.speed * 6.2831);
    let disp = (to / (d + 0.001)) * wave * f.strength * exp(-d * 0.008);
    let rim = exp(-abs(d * f.density * 0.06283 - f.time * f.speed * 6.2831 - 1.5707963) * 2.0)
        * f.strength * 0.25 * exp(-d * 0.004);
    let c = px_smooth(p - disp);
    put(id.xy, vec4<f32>(c.rgb + vec3<f32>(rim), c.a));
}
"#;

/// The layer catalogue names, in documentation order.
pub const LAYER_NAMES: [&str; 6] = [
    "passthrough",
    "tint",
    "gradient",
    "vignette",
    "scanline",
    "ripple",
];

/// Layer `name` → its WGSL body (`None` for unknown names — the renderer logs and skips).
pub fn layer_wgsl(name: &str) -> Option<&'static str> {
    match name {
        "passthrough" => Some(LAYER_PASSTHROUGH),
        "tint" => Some(LAYER_TINT),
        "gradient" => Some(LAYER_GRADIENT),
        "vignette" => Some(LAYER_VIGNETTE),
        "scanline" => Some(LAYER_SCANLINE),
        "ripple" => Some(LAYER_RIPPLE),
        _ => None,
    }
}

/// One configured layer as data (the `layers: […]` entry of `render.json`).
/// Colours stay `#rrggbb` strings here; [`LayerConfig::params`] resolves them to floats.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LayerConfig {
    /// Catalogue name (see [`LAYER_NAMES`]).
    pub name: String,
    /// Primary colour `#rrggbb` (tint / gradient start).
    pub tint: Option<String>,
    /// Secondary colour `#rrggbb` (gradient end).
    pub color2: Option<String>,
    /// Effect strength 0..1 (generic amount).
    pub strength: f32,
    /// Animation speed multiplier (rings/s, wave speed).
    pub speed: f32,
    /// Pattern density (wave count, inner radius, scanline period px, …).
    pub density: f32,
    /// Wind/drift (reserved for directional layers).
    pub wind: f32,
    /// Gradient direction in radians.
    pub angle: f32,
}

impl Default for LayerConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            tint: None,
            color2: None,
            strength: 0.5,
            speed: 1.0,
            density: 1.0,
            wind: 0.0,
            angle: 0.0,
        }
    }
}

/// The resolved numeric per-frame parameters (fed to the `Frame` uniform on GPU and to
/// [`crate::cpu_layers::apply_layer_cpu`] on the CPU canvas).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UniformParams {
    pub tint: [f32; 4],
    pub color2: [f32; 4],
    pub strength: f32,
    pub speed: f32,
    pub density: f32,
    pub wind: f32,
    pub angle: f32,
}

impl LayerConfig {
    /// Whether the name is in the catalogue.
    pub fn known(&self) -> bool {
        layer_wgsl(&self.name).is_some()
    }

    /// Resolve colours to floats (bad hex → white / black, never a panic).
    pub fn params(&self) -> UniformParams {
        let hex = |s: &Option<String>, fallback: [u8; 3]| {
            s.as_deref()
                .and_then(crate::content::parse_hex)
                .unwrap_or(fallback)
        };
        let t = hex(&self.tint, [255, 255, 255]);
        let c2 = hex(&self.color2, [0, 0, 0]);
        UniformParams {
            tint: [
                t[0] as f32 / 255.0,
                t[1] as f32 / 255.0,
                t[2] as f32 / 255.0,
                1.0,
            ],
            color2: [
                c2[0] as f32 / 255.0,
                c2[1] as f32 / 255.0,
                c2[2] as f32 / 255.0,
                1.0,
            ],
            strength: self.strength,
            speed: self.speed,
            density: self.density,
            wind: self.wind,
            angle: self.angle,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_and_modules_are_well_formed() {
        assert_eq!(LAYER_NAMES.len(), 6);
        for name in LAYER_NAMES {
            let body = layer_wgsl(name).unwrap_or_else(|| panic!("missing {name}"));
            assert!(layer_wgsl(name).is_some());
            let code = format!("{PRELUDE}\n{body}");
            assert!(code.contains("@group(0) @binding(0)"), "{name}");
            assert!(code.contains("fn over("), "{name} has the over entry point");
            assert!(code.contains("@compute @workgroup_size(16, 16)"), "{name}");
        }
        assert!(layer_wgsl("nope").is_none());
    }

    #[test]
    fn layer_config_defaults_and_param_resolution() {
        let lc: LayerConfig = serde_json::from_value(serde_json::json!({
            "name": "gradient", "tint": "#ff0000", "color2": "#0000ff", "angle": std::f32::consts::FRAC_PI_2, "strength": 0.8
        }))
        .unwrap();
        assert!(lc.known());
        let p = lc.params();
        assert_eq!(p.tint, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(p.color2, [0.0, 0.0, 1.0, 1.0]);
        assert!((p.angle - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
        assert!((p.strength - 0.8).abs() < 1e-6);
        assert!((p.speed - 1.0).abs() < 1e-6, "speed defaults to 1");
        // bad hex never panics, falls back
        let bad: LayerConfig =
            serde_json::from_value(serde_json::json!({"name": "tint", "tint": "red"})).unwrap();
        assert_eq!(bad.params().tint, [1.0, 1.0, 1.0, 1.0]);
        // unknown name is flagged (renderer logs + skips)
        let unk: LayerConfig = serde_json::from_value(serde_json::json!({"name": "warp"})).unwrap();
        assert!(!unk.known());
    }
}
