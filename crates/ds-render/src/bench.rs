//! The bench harness (DS-153 step 2, DS-161 step 5): on this machine, measure wgpu init
//! time, per-layer pipeline compile time, and per-frame ms for the 480×272 keys panel —
//! CPU canvas vs GPU round trip vs **each catalogue layer** on GPU and its CPU
//! approximation vs the full chain — printed as a table like hubdeck's (their RTX 3060
//! Ti: 9.1 ms CPU vs 1.5 ms GPU for a heavy ripple). Run with `ds-render --bench
//! [iters]` (release build for real numbers:
//! `cargo run --release -p ds-render -- --bench 200`).

use crate::canvas::{CpuCanvas, PANEL_H, PANEL_W};
use crate::content::{ContentState, ControlContent, Visual};
use crate::cpu_layers;
use crate::gpu::{self, GpuChain};
use crate::layers::{LayerConfig, UniformParams, LAYER_NAMES};
use std::time::Instant;

/// A representative content state for the bench: panel colour, 15 key tiles with
/// alternating colours + labels, dial colour + label.
pub fn bench_content() -> ContentState {
    let mut keys: [ControlContent; 15] = std::array::from_fn(|_| ControlContent::default());
    for (i, slot) in keys.iter_mut().enumerate() {
        *slot = ControlContent {
            image: Some(Visual::Color(format!(
                "#{:02x}{:02x}{:02x}",
                (i * 16) % 256,
                200 - i * 8,
                90 + i * 9
            ))),
            label: if i % 3 == 0 {
                Some(format!("K{i}"))
            } else {
                None
            },
        };
    }
    ContentState {
        panel: Some(Visual::Color("#101018".into())),
        keys,
        dial: ControlContent {
            image: Some(Visual::Color("#1a2a4a".into())),
            label: Some("DS-153".into()),
        },
    }
}

fn mean_ms(samples: &[u128]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.iter().sum::<u128>() as f64 / samples.len() as f64
}

/// Bench params for one layer (representative: the tint layer's wave, gradient with two
/// colours, etc. — defaults from [`LayerConfig`] plus a colour where the layer needs one).
fn bench_params(name: &str) -> UniformParams {
    let mut lc = LayerConfig {
        name: name.to_string(),
        ..Default::default()
    };
    match name {
        "tint" => {
            lc.tint = Some("#ff8800".into());
            lc.strength = 0.6;
        }
        "gradient" => {
            lc.tint = Some("#ff2200".into());
            lc.color2 = Some("#2244ff".into());
            lc.strength = 0.8;
            lc.angle = 0.6;
        }
        "vignette" => {
            lc.strength = 0.7;
            lc.density = 0.35;
        }
        "scanline" => {
            lc.strength = 0.45;
            lc.density = 3.0;
        }
        "ripple" => {
            lc.strength = 6.0;
            lc.speed = 1.5;
            lc.density = 4.0;
        }
        _ => {}
    }
    lc.params()
}

/// Run the bench and return the printed table (also `println!`s it).
pub fn run(iters: u32) -> String {
    let iters = iters.max(10);
    let content = bench_content();
    let mut out = String::new();
    let mut line = |s: String| {
        println!("{s}");
        out.push_str(&s);
        out.push('\n');
    };

    line("ds-render bench — keys panel 480x272, layer library (DS-161)".to_string());
    line(format!(
        "iterations per row: {iters}   cpu: {}",
        cpu_model()
    ));

    // CPU canvas compose + PNG
    let mut samples = Vec::with_capacity(iters as usize);
    for _ in 0..iters {
        let t = Instant::now();
        let canvas = CpuCanvas::compose_panel(&content);
        let _png = canvas.to_png();
        samples.push(t.elapsed().as_micros());
    }
    let cpu_compose_ms = mean_ms(&samples) / 1000.0;
    line(format!(
        "CPU canvas compose+png        : {cpu_compose_ms:>8.3} ms/frame"
    ));

    // CPU compose without png encode (pure pixel work)
    let mut samples = Vec::with_capacity(iters as usize);
    for _ in 0..iters {
        let t = Instant::now();
        let canvas = CpuCanvas::compose_panel(&content);
        std::hint::black_box(&canvas.px);
        samples.push(t.elapsed().as_micros());
    }
    let cpu_px_ms = mean_ms(&samples) / 1000.0;
    line(format!(
        "CPU canvas pixels only        : {cpu_px_ms:>8.3} ms/frame"
    ));

    // CPU approximation of each catalogue layer (the DS_RENDER_NO_GPU path)
    let canvas = CpuCanvas::compose_panel(&content);
    for name in LAYER_NAMES {
        let p = bench_params(name);
        let mut samples = Vec::with_capacity(iters as usize);
        for _ in 0..iters {
            let mut px = canvas.px.clone();
            let t = Instant::now();
            cpu_layers::apply_layer_cpu(&mut px, PANEL_W, PANEL_H, name, &p, 0.5, 1);
            std::hint::black_box(&px);
            samples.push(t.elapsed().as_micros());
        }
        line(format!(
            "CPU layer {name:<13}        : {:>8.3} ms/frame",
            mean_ms(&samples) / 1000.0
        ));
    }

    let Some(g) = gpu::get() else {
        line(format!(
            "GPU: not available ({} set or no adapter) — CPU-only table",
            crate::NO_GPU_ENV
        ));
        return out;
    };
    line(format!(
        "GPU adapter                   : {} (wgpu init {} ms)",
        g.adapter_name, g.init_ms
    ));

    // 0 layers: bare GPU round trip
    let mut chain0 = match GpuChain::new(&[], PANEL_W as u32, PANEL_H as u32) {
        Some(c) => c,
        None => {
            line("GPU chain (0 layers) failed to build".to_string());
            return out;
        }
    };
    let mut samples = Vec::with_capacity(iters as usize);
    for i in 0..iters {
        let t = Instant::now();
        let out_px = chain0.render(&canvas.px, i as f32 * 0.033, 0.033, 1);
        std::hint::black_box(&out_px);
        samples.push(t.elapsed().as_micros());
    }
    line(format!(
        "GPU 0 layers (roundtrip)      : {:>8.3} ms/frame",
        mean_ms(&samples) / 1000.0
    ));

    // one layer per catalogue entry: compile time + per-frame ms
    let mut chain_all_names: Vec<String> = Vec::new();
    for name in LAYER_NAMES {
        let names = vec![name.to_string()];
        let mut chain = match GpuChain::new(&names, PANEL_W as u32, PANEL_H as u32) {
            Some(c) => c,
            None => {
                line(format!("GPU chain ({name}) failed to build"));
                continue;
            }
        };
        chain.set_layer_params(0, bench_params(name));
        for (lname, ms) in chain.compile_ms() {
            line(format!("  pipeline compile {lname:<13}: {ms:>8} ms"));
        }
        let mut samples = Vec::with_capacity(iters as usize);
        for i in 0..iters {
            let t = Instant::now();
            let out_px = chain.render(&canvas.px, i as f32 * 0.033, 0.033, 1);
            std::hint::black_box(&out_px);
            samples.push(t.elapsed().as_micros());
        }
        line(format!(
            "GPU 1 layer {name:<13}      : {:>8.3} ms/frame",
            mean_ms(&samples) / 1000.0
        ));
        chain_all_names.push(name.to_string());
    }

    // the full chain: every layer in order
    if let Some(mut chain_all) = GpuChain::new(&chain_all_names, PANEL_W as u32, PANEL_H as u32) {
        for (i, name) in chain_all_names.iter().enumerate() {
            chain_all.set_layer_params(i, bench_params(name));
        }
        let mut samples = Vec::with_capacity(iters as usize);
        for i in 0..iters {
            let t = Instant::now();
            let out_px = chain_all.render(&canvas.px, i as f32 * 0.033, 0.033, 1);
            std::hint::black_box(&out_px);
            samples.push(t.elapsed().as_micros());
        }
        line(format!(
            "GPU all {} layers chain       : {:>8.3} ms/frame",
            chain_all_names.len(),
            mean_ms(&samples) / 1000.0
        ));
    }

    line(String::new());
    line("reference (hubdeck, same RTX 3060 Ti class): 9.1 ms CPU vs 1.5 ms GPU per frame (heavy ripple)".to_string());
    line(format!(
        "summary: CPU compose+png {cpu_compose_ms:.3} ms | GPU 0L roundtrip row above | per-layer + full-chain rows above, per 480x272 frame",
    ));
    out
}

fn cpu_model() -> String {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("model name"))
                .map(|l| l.split(':').nth(1).unwrap_or("").trim().to_string())
        })
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bench_content_composes() {
        let cs = bench_content();
        let panel = CpuCanvas::compose_panel(&cs);
        assert_eq!((panel.w, panel.h), (PANEL_W, PANEL_H));
        assert_eq!(panel.px.len(), PANEL_W * PANEL_H * 4);
        let png = panel.to_png();
        assert!(png.starts_with(b"\x89PNG"));
    }

    #[test]
    fn bench_runs_with_few_iters_and_prints_a_table() {
        let table = run(10);
        assert!(table.contains("480x272"));
        assert!(table.contains("ms/frame"));
    }
}
