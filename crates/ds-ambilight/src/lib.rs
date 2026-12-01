//! `ds-ambilight` — the DS-151 ambilight/backlight helper (binary + library).
//!
//! A separate process surface that turns video into deck light: it samples deck
//! screen frames over the daemon's read-only `/preview/ws` `frame` op (~10 Hz) or a
//! camera via an `ffmpeg` rawvideo pipe, extracts per-region average/dominant/band
//! colours, smooths them over time (ported from salon-deck's `deck_screen.py` /
//! `deck_backlight.py`), and writes **LED/backlight state paths only**
//! (`/controls/base/led`, `/controls/{knobs,faders,rollers}/<n>/led`,
//! `/controls/{keys,dial}/brightness`) through the daemon control socket.
//!
//! Hard rule (docs/10-architecture.md §4): **only `ds-daemon` opens the MasterHub
//! HID device**. This process never touches HID, `/dev/hidraw`, or the device stream
//! — it is an unprivileged peer like the CLI: reads via `/preview/ws`, writes via
//! `set` on the daemon socket. The camera (`/dev/video*`) is fair game but is
//! released (child killed) on shutdown; the default source is screen frames.
//!
//! Pipeline (a faithful port of the salon-deck python path):
//! source frame → per-region colour extraction → EMA smoothing (alpha, jump-snap) →
//! brightness mapping (peak-luminance band clamp 20..100 / screen clamp 15..100) →
//! latest-wins offer slot → drain at `writer_hz` as ONE `set` transaction per frame,
//! unchanged values skipped, at most `max_sets_per_frame` writes per drain.

pub mod color;
pub mod config;
pub mod log;
pub mod pipeline;
pub mod placement;
pub mod selector;
pub mod source;
pub mod watch;
pub mod writer;
pub mod ws;

pub use config::{Brightness, Config, Region, RegionMode, ScreenCfg, SourceKind};
pub use pipeline::Pipeline;
pub use placement::{PlacementClient, PlacementMap};
pub use selector::{Order, Palette, SelKind, Selector};

/// Crate name, for logs and `--version`.
pub const CRATE_NAME: &str = "ds-ambilight";

/// Crate version, read from `Cargo.toml` at compile time.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
pub use watch::{ConfigWatch, WatchCfg};
