//! The WGSL shader layers — data, like hubdeck's `engine/gpu.rs` layers: each layer is a
//! complete WGSL module with the same bindings (binding 0 `Frame` uniform, 1 `src` read
//! storage, 2 `dst` read-write storage) and one compute entry point `over` dispatched over
//! the canvas. The prototype ships two: a passthrough and a tint wave.

/// The bindings every layer gets (hubdeck `gpu.rs` binding model, prototype-sized).
pub const PRELUDE: &str = r#"
struct Frame {
    size: vec2<u32>,
    time: f32,
    dt: f32,
    tint: vec4<f32>,
    strength: f32,
    speed: f32,
    density: f32,
    wind: f32,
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
/// (`strength`, `speed`, `time`) — the gpu.rs-style "living deck" effect, prototype-sized.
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

/// The layer catalogue by name (config `layers: [{"name": "tint", …}]`).
pub fn layer_wgsl(name: &str) -> Option<&'static str> {
    match name {
        "passthrough" => Some(LAYER_PASSTHROUGH),
        "tint" => Some(LAYER_TINT),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_and_modules_are_well_formed() {
        assert!(layer_wgsl("passthrough").is_some());
        assert!(layer_wgsl("tint").is_some());
        assert!(layer_wgsl("nope").is_none());
        for (name, body) in [("passthrough", LAYER_PASSTHROUGH), ("tint", LAYER_TINT)] {
            let code = format!("{PRELUDE}\n{body}");
            assert!(code.contains("@group(0) @binding(0)"), "{name}");
            assert!(code.contains("fn over("), "{name} has the over entry point");
            assert!(code.contains("@compute @workgroup_size(16, 16)"), "{name}");
        }
    }
}
