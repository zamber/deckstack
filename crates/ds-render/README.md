# ds-render — the shippable renderer peer process (DS-153 prototype → DS-161 productionized)

A standalone Rust binary that owns the deck's **screen canvases** — the keys panel
(480×272) and the dial (240×240) — renders **content state** (plus a WGSL shader layer
library via `wgpu`, with CPU approximations of every layer) into frames, and pushes them
to the `ds-daemon` **stream socket** (DSF1, targets `keys` / `dial`). Design:
`docs/breakdowns/salon-deck-decoupling.md` §3 — consumers (e.g. a Python UI loop) send
*content* (icons/labels/text/colours/images) as state; **no consumer loop ever does pixel
work again**; `ds-render` is the single pixel producer for the panel/dial.

**No HID, ever.** Like every peer process, `ds-render` only talks to the daemon's Unix
sockets (`daemon.sock` for control/state, `stream.sock` for frames). Only `ds-daemon`
opens the MasterHub.

## Layout

```
crates/ds-render/
├── Cargo.toml                  # lib ds_render + bin ds-render
├── README.md                   # this file
├── ds-render.service.example   # systemd user unit (see Operations)
├── render.json.example        # annotated example config
├── src/
│   ├── lib.rs                  # crate docs, NO_GPU_ENV = DS_RENDER_NO_GPU
│   ├── content.rs              # content schema: /controls → ContentState (schemas/state.json)
│   ├── canvas.rs               # CPU canvas: compose_panel 480x272 / compose_dial 240x240 → PNG
│   ├── font.rs                 # embedded 5x7 bitmap font for labels (no font dependency)
│   ├── layers.rs               # WGSL layer library as data + LayerConfig (name + params)
│   ├── cpu_layers.rs           # CPU approximation of EVERY catalogue layer (DS_RENDER_NO_GPU)
│   ├── gpu.rs                  # one-time wgpu init + GpuChain (hubdeck engine/gpu.rs model)
│   ├── stream.rs               # DSF1 push client on stream.sock (reconnect + credit re-handshake)
│   ├── render.rs               # RenderConfig + Renderer: subscribe, compose, push on change,
│   │                           #   config hot-reload (poll), reconnect retry loop, panic-free tick
│   ├── bench.rs                # bench harness: init / per-layer compile / per-frame ms table
│   └── main.rs                 # the ds-render binary (CLI below)
└── tests/vdev.rs               # integration: PRIVATE ds-vdev + ds-daemon, frames on vdev + /preview/ws
```

Pipeline per target: `/controls` state → `ContentState` → `CpuCanvas::compose_*` → layer
pass (WGSL `GpuChain` on GPU, else `cpu_layers` approximations) → PNG → `StreamPusher`
(DSF1) → daemon re-encodes to device JPEG → deck screen. Push-on-change by default
(`fps: 0`); steady state ≈ 0 pushes (design §3 rate budget ≤ 30 fps/module; DS-154 in
the daemon skips identical frames at the device edge anyway).

## Content schema (what consumers send)

Consumers write **content** under `/controls` (never pixels) — the exact shapes are
`schemas/state.json` `screenControl` / `panelControl` / `visual`:

| path | fields | visual kinds (`image`) |
|---|---|---|
| `/controls/panel/image` | panel-wide | `color` `{"kind":"color","value":"#rrggbb"}`, `file` `{"kind":"file","path":"/abs.png"}`, `icon` `{"kind":"icon","name":"tabler:bolt"}`, `text` `{"kind":"text","value":"…","fg"?,"bg"?}`, `frame` (reference), plus panel-only bulk `colors` (exactly 15 `#rrggbb`, one per key window) |
| `/controls/keys/<0-14>/image`, `/label` | per key | same visual kinds **except** `colors` (panel-only, rejected by the schema) |
| `/controls/dial/image`, `/label` | dial | same as a key |

The renderer parses these into `ContentState` (`src/content.rs`); unknown/malformed
values parse to `None` and render as the fallback dark tile — **bad content can never
panic the loop** (per-target compose is additionally `catch_unwind`ed; on panic the
target keeps its last good frame on the device and the error is logged). Labels render
in the embedded 5×7 font. Panel background: a panel `color`/`file` fills the whole
480×272; `colors` fills the 15 key windows; per-key `image` draws over them.

## Config schema (`render.json`, all fields optional — see `render.json.example`)

```json
{
  "socket": "/run/user/1000/deckstack/daemon.sock",
  "stream_sock": "/run/user/1000/deckstack/stream.sock",
  "token": "/run/user/1000/deckstack/token",
  "targets": ["keys", "dial"],
  "fps": 0,
  "poll_ms": 100,
  "layers": [
    { "name": "vignette", "strength": 0.45, "density": 0.35 },
    { "name": "scanline", "strength": 0.25, "density": 3.0 },
    { "name": "ripple", "strength": 4.0, "speed": 1.2, "density": 4.0 }
  ]
}
```

- `targets` — stream targets to render; `keys` (480×272 panel) and `dial` (240×240).
- `fps` — `0` = push on content change only (default); `> 0` re-pushes at that rate
  (needed for animated layers such as `ripple`/`tint`).
- `layers` — the layer library applied **in order** to every target's canvas. Each entry
  is data: `name` + params. Unknown names are logged and skipped (never fatal).
- The config file is **hot-reloaded**: the run loop polls it and applies changes (new
  targets get stream sessions, layer changes rebuild the GPU chains, `fps`/`poll_ms`
  take effect immediately). The watch compares a content hash, so an atomic rename
  (`write temp + rename`) is picked up reliably; a broken file is logged and ignored
  (the old config keeps running).

### Layer library (`src/layers.rs`, catalogue `LAYER_NAMES`)

Each layer is a complete WGSL module with the fixed binding layout (0 `Frame` uniform,
1 `src` read storage, 2 `dst` read-write storage) and one
`@compute @workgroup_size(16,16) fn over` entry point — the hubdeck `gpu.rs` layer model.
Every layer also has a CPU approximation in `src/cpu_layers.rs` (same maths, nearest
sample for ripple) so `DS_RENDER_NO_GPU=1` renders every layer instead of skipping.

| layer | effect | params |
|---|---|---|
| `passthrough` | copy src→dst (minimal GPU round trip) | — |
| `tint` | colour wave: ×`tint`, modulated by a travelling sine | `tint`, `strength`, `speed`, `density` |
| `gradient` | linear gradient `tint`→`color2` along `angle`, blended over the frame | `tint`, `color2`, `angle`, `density`, `strength` |
| `vignette` | radial darkening toward the edges | `strength` (amount), `density` (inner radius fraction) |
| `scanline` | CRT scanlines, one dark band per `density` px | `strength`, `density` (period px) |
| `ripple` | expanding concentric rings displace the picture (bilinear re-sample) + bright rim | `strength`, `speed`, `density`, `seed` (centre pick; 0 = centre) |

Params map onto the `Frame` uniform (`size/time/dt/tint/color2/strength/speed/density/
wind/angle/seed`) — `src/gpu.rs` mirrors the WGSL `Frame` struct member-for-member.

## Robustness (DS-161)

- **Daemon reconnect:** service mode retries `Renderer::connect` with backoff
  (500 ms → 30 s cap) and `Renderer::run` reconnects mid-run on any control-plane error
  (fresh connect + hello/auth + `/controls` subscribe). `--once` fails fast instead.
- **Stream reconnect:** a failed push re-handshakes the stream session in place
  (`StreamPusher::reconnect`: fresh socket + `stream-open` + first `stream-credit`
  grant); a full reconnect rebuilds all sessions. Producer `seq` keeps counting up.
- **Panic-free on bad content:** malformed visuals parse to `None` (fallback tile),
  unreadable files fall back to a dark tile, and a compose panic is caught per target —
  log line + the device keeps the last good frame.
- **Config hot-reload** as above.

## Usage

```
ds-render [--socket PATH] [--stream-sock PATH] [--token PATH] [--config PATH]
          [--once] [--duration SECS] [--bench [ITERS]] [--dump-config] [--version]
```

Defaults: control socket = the daemon's default path (`ds-ipc`), stream socket and
token file next to it, config = `render.json` next to them. `--once` renders and pushes
one frame (used by the integration test); otherwise it runs until SIGTERM as a service.

Env: `DS_RENDER_NO_GPU=1` forces the CPU canvas **plus the CPU layer approximations**
(hubdeck's `HUBDECK_NO_GPU` pattern); without it, the first usable adapter is taken
(`power_preference: HighPerformance`). With no GPU at all the CPU path is used
automatically.

## Operations

- **Install:** `cargo install --path crates/ds-render --locked` (or
  `cargo build --release -p ds-render` and copy `target/release/ds-render` to
  `~/.local/bin/`).
- **Run as a user service:** copy `ds-render.service.example` to
  `~/.config/systemd/user/ds-render.service`, point it at your `render.json`
  (`render.json.example` as the starting point), then
  `systemctl --user daemon-reload && systemctl --user enable --now ds-render.service`.
  The unit orders after `deckstack.service` when present (and ds-render retries on its
  own, so a boot race is harmless). `Restart=on-failure` covers crashes.
- **Logs:** `journalctl --user -u ds-render -f` (all diagnostics go to stderr with a
  `[ds-render]` prefix).
- **CPU-only mode:** `Environment=DS_RENDER_NO_GPU=1` in the unit (or a drop-in under
  `~/.config/systemd/user/ds-render.service.d/`). Every layer still renders, as a CPU
  approximation.
- **Bench:** `ds-render --bench 300` (release build for real numbers).

## Bench (this machine, release build, `ds-render --bench 300`, DS-161 layer library)

Machine: AMD Ryzen 5 5600X, **NVIDIA GeForce RTX 3060 Ti** (Vulkan) — the same card
class as hubdeck's reference bench.

| measurement | value |
|---|---|
| wgpu init (adapter+device, once) | 245 ms |
| CPU canvas compose+PNG, 480×272 | 0.544 ms/frame |
| CPU canvas pixels only | 0.157 ms/frame |
| CPU layer passthrough / tint / gradient / vignette / scanline / ripple | 0.000 / 1.014 / 0.735 / 0.776 / 0.270 / 4.448 ms/frame |
| pipeline compile per layer (passthrough/tint/gradient/vignette/scanline/ripple) | 13 / 5 / 5 / 6 / 5 / 8 ms |
| GPU 0 layers (upload+copy+readback roundtrip) | 0.228 ms/frame |
| GPU 1 layer: passthrough / tint / gradient / vignette / scanline / ripple | 0.174 / 0.158 / 0.183 / 0.171 / 0.165 / 0.164 ms/frame |
| GPU all 6 layers chained | 0.279 ms/frame |

Reference (hubdeck, same RTX 3060 Ti class): 9.1 ms CPU vs 1.5 ms GPU per frame for a
heavy ripple. Our shape matches and is stronger: the full 6-layer GPU chain (0.279 ms)
beats even the bare CPU compose+PNG (0.544 ms), and the heavy `ripple` layer is
0.164 ms on GPU vs 4.448 ms on CPU (~27×). Debug-build numbers are ~10–40× higher —
run the bench in release. `DS_RENDER_NO_GPU=1 ds-render --bench` prints the CPU-only
table (the CPU layer rows above).

## Tests

- Unit: content schema parsing, canvas compose, font, WGSL catalogue well-formedness,
  `LayerConfig` param resolution, CPU approximation of every layer (vignette corners,
  scanline bands, gradient endpoints, ripple displacement in bounds), config parse +
  hot-reload watch (content-hash, broken file ignored), `Frame` uniform layout, bench
  table — `cargo test -p ds-render --lib` (28 tests).
- Integration (`tests/vdev.rs`, **private** ds-vdev + `ds-daemon --preview` on a temp
  dir — never the shared demo): content state → vdev frames (`frames panel`/`dial`, seq
  advances on change) + `/preview/ws` `frame` op returns the frame; **bad content
  (unreadable file, over-long label) does not panic and still pushes**; **daemon
  restart → `Renderer::reconnect` → next tick lands on the vdev** (stream credit
  re-handshake). Skips cleanly when the daemon binary is not built.

```
cargo test -p ds-render          # 31 tests, all green
```
