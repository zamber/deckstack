//! `ds-render` — the DS-153 prototype renderer: a standalone peer process that owns
//! the keys-panel (480×272) and dial (240×240) canvases, composes **content state**
//! (`/controls/keys/<n>/image`, `/controls/keys/<n>/label`, `/controls/panel/image`,
//! `/controls/dial/image|label` — `schemas/state.json` `screenControl`/`visual`),
//! optionally runs **WGSL shader layers** over the canvas via wgpu (the hubdeck
//! `engine/gpu.rs` layer model: layers as data, one round trip per chain), and pushes
//! the resulting frames to the daemon **stream socket** (DSF1, targets `keys`/`dial`).
//!
//! Design: `docs/breakdowns/salon-deck-decoupling.md` §3. Consumers (e.g. a Python UI)
//! only send content as state; no consumer loop ever does pixel work. Like every
//! peer, this process **never touches HID** — only `ds-daemon` opens the MasterHub;
//! frames go over `stream.sock`, content over `daemon.sock`.
//!
//! GPU selection mirrors hubdeck's `HUBDECK_NO_GPU`: `DS_RENDER_NO_GPU=1` (or no usable
//! adapter) selects the **CPU canvas** with identical output, so the process always
//! works. Modules:
//!
//! - [`content`] — the content schema read from `/controls` state;
//! - [`canvas`] — the CPU canvas (compose panel/dial frames);
//! - [`font`] — the tiny embedded 5×7 bitmap font used for labels;
//! - [`layers`] — the WGSL shader layer library (passthrough, tint, gradient, vignette,
//!   scanline, ripple) as data (name + params);
//! - [`cpu_layers`] — CPU approximations of every catalogue layer (the
//!   `DS_RENDER_NO_GPU` path renders them, never silently skips);
//! - [`gpu`] — one-time wgpu init + the layer chain renderer (hubdeck `gpu.rs` model);
//! - [`stream`] — the DSF1 frame-push client on `stream.sock` (with reconnect +
//!   credit re-handshake);
//! - [`render`] — the renderer loop: subscribe content, recompose, push on change,
//!   hot-reload the config, reconnect on failure;
//! - [`bench`] — the bench harness (init / pipeline compile / per-frame ms table).

pub mod bench;
pub mod canvas;
pub mod content;
pub mod cpu_layers;
pub mod font;
pub mod gpu;
pub mod layers;
pub mod render;
pub mod stream;

pub use canvas::{CpuCanvas, DIAL_SIZE, PANEL_H, PANEL_W};
pub use content::{ContentState, Visual};
pub use layers::{LayerConfig, LAYER_NAMES};
pub use render::{RenderConfig, Renderer};

/// Crate name, for logs and `--version`.
pub const CRATE_NAME: &str = "ds-render";

/// Crate version, read from `Cargo.toml` at compile time.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Env var selecting the CPU canvas even when a GPU is available (hubdeck's
/// `HUBDECK_NO_GPU` pattern, design §3.3).
pub const NO_GPU_ENV: &str = "DS_RENDER_NO_GPU";
