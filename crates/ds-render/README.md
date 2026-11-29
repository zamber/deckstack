# ds-render — DS-153 prototype GPU renderer peer process

A standalone Rust binary that owns the deck's **screen canvases** — the keys panel
(480×272) and the dial (240×240) — renders **content state** (plus optional WGSL shader
layers via `wgpu`) into frames, and pushes them to the `ds-daemon` **stream socket**
(DSF1, targets `keys` / `dial`). Design: `docs/breakdowns/salon-deck-decoupling.md` §3 —
consumers (e.g. a Python UI loop) send *content* (icons/labels/text/colours/images) as
state; **no consumer loop ever does pixel work again**; `ds-render` is the single pixel
producer for the panel/dial.

**No HID, ever.** Like every peer process, `ds-render` only talks to the daemon's Unix
sockets (`daemon.sock` for control/state, `stream.sock` for frames). Only `ds-daemon`
opens the MasterHub. The camera, if ever added as a source, would be the only device
this process touches.

## Layout

```
crates/ds-render/
├── Cargo.toml          # lib ds_render + bin ds-render (workspace glob picks it up)
├── src/
│   ├── lib.rs          # crate docs, NO_GPU_ENV = DS_RENDER_NO_GPU
│   ├── content.rs      # content schema: /controls → ContentState (schemas/state.json)
│   ├── canvas.rs       # CPU canvas: compose_panel 480x272 / compose_dial 240x240 → PNG
│   ├── font.rs         # embedded 5x7 bitmap font for labels (no font dependency)
│   ├── layers.rs       # WGSL shader layers as data (PRELUDE + passthrough + tint)
│   ├── gpu.rs          # one-time wgpu init + GpuChain (hubdeck engine/gpu.rs model)
│   ├── stream.rs       # DSF1 push client on stream.sock (DSctl stream-open/credit/ack)
│   ├── render.rs       # RenderConfig + Renderer: subscribe content, compose, push on change
│   ├── bench.rs        # bench harness: init / pipeline compile / per-frame ms table
│   └── main.rs         # the ds-render binary (CLI below)
└── tests/vdev.rs       # integration: own ds-vdev + ds-daemon, frames on vdev + /preview/ws
```

Pipeline per target: `/controls` state → `ContentState` → `CpuCanvas::compose_*` →
optional `GpuChain::render` (WGSL layers) → PNG → `StreamPusher::push` (DSF1) → daemon
re-encodes to device JPEG → deck screen. Push-on-change by default (`fps: 0`); steady
state ≈ 0 pushes (design §3 rate budget ≤ 30 fps/module).

## Usage

```
ds-render [--socket PATH] [--stream-sock PATH] [--token PATH] [--config PATH]
          [--once] [--duration SECS] [--bench [ITERS]] [--dump-config] [--version]
```

Defaults: control socket = the daemon's default path (`ds-ipc`), stream socket and
token file next to it, config = `render.json` next to them. `--once` renders and pushes
one frame (used by the integration test); otherwise it runs until SIGTERM.

Env: `DS_RENDER_NO_GPU=1` forces the CPU canvas (hubdeck's `HUBDECK_NO_GPU` pattern);
without it, the first usable adapter is taken (`power_preference: HighPerformance`).
With no GPU at all the CPU canvas is used automatically — identical output.

## Config schema (`render.json`, all fields optional)

```json
{
  "socket": "/run/deckstack/daemon.sock",
  "stream_sock": "/run/deckstack/stream.sock",
  "token": "/run/deckstack/token",
  "targets": ["keys", "dial"],
  "fps": 0,
  "layers": [
    { "name": "tint", "tint": "#ff8800", "strength": 0.6, "speed": 1.0, "density": 1.0 }
  ],
  "poll_ms": 100
}
```

- `targets` — stream targets to render; `keys` (480×272 panel) and `dial` (240×240).
- `fps` — `0` = push on content change only (default); `> 0` re-pushes at that rate
  (needed for animated shader layers).
- `layers` — WGSL shader layers applied in order to every target's canvas. Catalogue
  (see `src/layers.rs`): `passthrough` (copy) and `tint` (animated colour wave driven by
  `tint` `#rrggbb`, `strength` 0..1, `speed`, `density`). Each layer is a full WGSL
  module with the fixed binding layout (0 `Frame` uniform, 1 `src` read storage,
  2 `dst` read-write storage) and one `@compute @workgroup_size(16,16) fn over` entry
  point — the hubdeck `gpu.rs` layer model.
- Content paths read (per `schemas/state.json` `screenControl`/`visual`):
  `/controls/panel/image`, `/controls/keys/<0-14>/image|label`, `/controls/dial/image|label`.
  Visual kinds: `color` `#rrggbb`, `file` (abs path), `icon` `tabler:<name>`, `text`,
  `colors` (panel bulk 15-tile).

## GPU layer model (hubdeck `engine/gpu.rs`, prototype-sized)

`gpu::Gpu::get()` initialises wgpu **once** (adapter + device, `pollster` for the
async calls), `GpuChain` builds one `ShaderLayer` per configured layer (shader module +
compute pipeline + bind group layout + frame/src/dst buffers), and `render()` uploads
the canvas **once**, dispatches each layer's `over` pass chaining dst→next src, and
reads the final buffer back **once**. The `Frame` uniform carries size/time/dt/tint/
strength/speed/density/seed per frame.

## Bench (this machine, release build, `ds-render --bench 300`)

Machine: AMD Ryzen 5 5600X, **NVIDIA GeForce RTX 3060 Ti** (Vulkan, NVIDIA 620.73.04) —
the same card class as hubdeck's reference bench.

| measurement                                   | value          |
|-----------------------------------------------|----------------|
| wgpu init (adapter+device, once)              | 313 ms         |
| pipeline compile `passthrough`                | 6 ms           |
| pipeline compile `tint`                       | 4 ms           |
| CPU canvas compose+PNG, 480×272               | 0.533 ms/frame |
| CPU canvas pixels only                        | 0.154 ms/frame |
| GPU 0 layers (upload+copy+readback roundtrip) | 0.243 ms/frame |
| GPU 2 layers (passthrough+tint)               | 0.196 ms/frame |

Reference (hubdeck, same RTX 3060 Ti class): 9.1 ms CPU vs 1.5 ms GPU per frame. Our
prototype canvas is much simpler than hubdeck's full scene, so absolute numbers are
lower; the shape matches: the GPU round trip plus two compute layers costs less than
the CPU compose+PNG encode, and each added layer is ~free relative to the round trip.
Debug-build numbers are ~10-40× higher (e.g. CPU compose+PNG 24 ms in debug) — run the
bench in release.

## Tests

- Unit: content schema parsing, canvas compose (panel/dial/labels/file visual), font,
  WGSL layer catalogue, config parse, `Frame` uniform layout, base64 — `cargo test -p ds-render --lib`.
- Integration (`tests/vdev.rs`): boots a **private** ds-vdev + the real `ds-daemon
  --preview` on a temp dir, sets `/controls/keys/3/image|label` and `/controls/dial/*`
  via the daemon API, runs one `Renderer::tick`, and asserts (a) frames arrive at the
  vdev (`ds_vdev::ctl` `frames panel` / `frames dial`, seq advances on content change),
  and (b) the `/preview/ws` `frame` op returns the frame (base64 PNG/JPEG) via a
  hand-rolled WebSocket client. Skips cleanly when the daemon binary is not built.
- `DS_RENDER_NO_GPU=1 ds-render --bench` prints the CPU-only table (verified above).

```
cargo test -p ds-render          # 21 tests, all green
```
