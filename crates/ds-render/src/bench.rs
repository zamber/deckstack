//! The bench harness (DS-153 step 2): on this machine, measure wgpu init time, pipeline
//! compile time, and per-frame ms for the 480×272 keys panel with **0** and **2** shader
//! layers vs the **CPU canvas**, printed as a table like hubdeck's (their RTX 3060 Ti:
//! 9.1 ms CPU vs 1.5 ms GPU). Run with `ds-render --bench [iters]` (release build for
//! real numbers: `cargo run --release -p ds-render -- --bench 200`).

use crate::canvas::{CpuCanvas, PANEL_H, PANEL_W};
use crate::content::{ContentState, ControlContent, Visual};
use crate::gpu::{self, GpuChain};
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

    line("ds-render bench — keys panel 480x272 (DS-153)".to_string());
    line(format!(
        "iterations per row: {iters}   cpu: {}",
        cpu_model()
    ));

    // CPU canvas compose
    let mut samples = Vec::with_capacity(iters as usize);
    for _ in 0..iters {
        let t = Instant::now();
        let canvas = CpuCanvas::compose_panel(&content);
        let _png = canvas.to_png();
        samples.push(t.elapsed().as_micros());
    }
    let cpu_compose_ms = mean_ms(&samples) / 1000.0;
    line(format!(
        "CPU canvas compose+png   : {cpu_compose_ms:>8.3} ms/frame"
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
        "CPU canvas pixels only   : {cpu_px_ms:>8.3} ms/frame"
    ));

    let Some(g) = gpu::get() else {
        line(format!(
            "GPU: not available ({} set or no adapter) — CPU-only table",
            crate::NO_GPU_ENV
        ));
        return out;
    };
    line(format!(
        "GPU adapter              : {} (wgpu init {} ms)",
        g.adapter_name, g.init_ms
    ));

    // a representative canvas to push through the chains
    let canvas = CpuCanvas::compose_panel(&content);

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
    let gpu0_ms = mean_ms(&samples) / 1000.0;
    line(format!(
        "GPU 0 layers (roundtrip) : {gpu0_ms:>8.3} ms/frame"
    ));

    // 2 layers: passthrough + tint
    let names = vec!["passthrough".to_string(), "tint".to_string()];
    let mut chain2 = match GpuChain::new(&names, PANEL_W as u32, PANEL_H as u32) {
        Some(mut c) => {
            c.set_layer_params(1, [1.0, 0.53, 0.0, 1.0], 0.6, 1.0, 1.0);
            c
        }
        None => {
            line("GPU chain (2 layers) failed to build".to_string());
            return out;
        }
    };
    for (name, ms) in chain2.compile_ms() {
        line(format!("  pipeline compile {name:<12}: {ms:>8} ms"));
    }
    let mut samples = Vec::with_capacity(iters as usize);
    for i in 0..iters {
        let t = Instant::now();
        let out_px = chain2.render(&canvas.px, i as f32 * 0.033, 0.033, 1);
        std::hint::black_box(&out_px);
        samples.push(t.elapsed().as_micros());
    }
    let gpu2_ms = mean_ms(&samples) / 1000.0;
    line(format!(
        "GPU 2 layers (passthrough+tint): {gpu2_ms:>8.3} ms/frame"
    ));

    line(String::new());
    line("reference (hubdeck, same RTX 3060 Ti class): 9.1 ms CPU vs 1.5 ms GPU".to_string());
    line(format!(
        "summary: CPU compose+png {:.3} ms | GPU 0L {:.3} ms | GPU 2L {:.3} ms per 480x272 frame",
        cpu_compose_ms, gpu0_ms, gpu2_ms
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
