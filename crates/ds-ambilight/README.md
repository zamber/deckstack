# ds-ambilight — ambilight/backlight helper (DS-151)

A separate process that turns video into deck light. It reads deck **screen frames**
from the daemon's read-only `/preview/ws` `frame` op (~10 Hz) or a **camera** via an
`ffmpeg` rawvideo pipe, extracts per-region colours, smooths them over time, and
writes **LED/backlight state paths** through the daemon control socket.

```
 ds-ambilight process                    ds-daemon                    MasterHub
 ┌──────────────────┐   set /controls/…/led   ┌──────────┐    HID    ┌───┐
 │ source (frames/  │ ──NDJSON over daemon.sock→│  state   │───────────→│LED│
 │  camera)         │  (ds-client)            │  router  │            └───┘
 │ → decode → region│                         │  frames  │←── device frames
 │   colour → smooth│ ←── /preview/ws frame op ┼──────────┘   (only ds-daemon
 └──────────────────┘   (read-only WS, token)  └──────────┘    opens HID)
```

## Why a separate process, and why no HID

salon-deck's python ran capture → colour extraction → LED commands inside the asyncio
engine loop, which is the CPU strain the owner observed. Here the pipeline is a small
tokio process of its own; the deckstack rule is structural (docs/10-architecture.md
§4): **only `ds-daemon` may open the MasterHub HID device**. This helper never touches
HID/hidraw — it is an unprivileged peer like the CLI: it *reads* frames via the
read-only preview WS and *writes* only LED/backlight state paths via `set` on the
daemon socket. The camera (`/dev/video*`) is fair game but is released (ffmpeg child
killed, `kill_on_drop`) on shutdown; the default source is screen frames, so no
camera is opened at all unless configured.

## Usage

```
ds-ambilight [--socket PATH] [--preview-port N] [--token-file PATH]
             [--config PATH] [--once] [--duration SECS] [--dump-config]
```

Defaults: socket `$XDG_RUNTIME_DIR/deckstack/daemon.sock`, preview port from
`<data-dir>/http.port` (the preview surface must run: `ds-daemon run --preview`),
token `<data-dir>/token`, config `<data-dir>/ambilight.json` (embedded defaults when
the file is absent). `--once` runs a single sample tick + drain (used by tests);
`--duration N` bounds the run.

## Config schema (`ambilight.json`, all fields optional — defaults shown)

```jsonc
{
  "source": "screen-frames",            // "screen-frames" | "camera"
  "preview_port": null,                  // null → read <data-dir>/http.port
  "poll_hz": 10,                         // frame poll rate
  "targets": ["keys"],                   // frames to poll: "keys" | "dial" | "key:N"
  "regions": [                           // frame regions → LED controls
    { "frame": "keys", "rect": [0,0,1,1], "mode": "dominant",
      "brightness": "luminance",
      "controls": ["/controls/base/led"] },
    { "frame": "keys", "rect": [0,0,1,1], "mode": "band", "columns": 2,
      "brightness": "peak",
      "controls": ["/controls/knobs/0/led", "/controls/knobs/1/led"] }
  ],
  "smoothing_alpha": 0.35,               // EMA; snap when a channel jumps > jump_threshold
  "jump_threshold": 60,
  "change_threshold": 8,                 // writer skips writes below this per channel
  "min_led_brightness": 4,
  "min_screen_brightness": 18,
  "screen_backlight_paths": ["/controls/keys/0/brightness", "/controls/dial/brightness"],
  "writer_hz": 20,                       // drain rate of the latest-wins offer slot
  "max_sets_per_frame": 3,
  "camera": { "device": "/dev/video0", "width": 640, "height": 480, "fps": 10 }
}
```

- `rect` is fractional `[fx, fy, fw, fh]` of the frame (0..1).
- `mode`: `average` (region mean, 1 control) | `dominant` (24-hue-bin dominant colour,
  salon-deck `screen_colour`; 1 control) | `band` (`columns` vertical slice averages,
  salon-deck `band_colors`; exactly `columns` controls).
- `brightness`: `peak` (band peak luminance → 20..100, `band_brightness`) |
  `luminance` (`15+105·lum` → 15..100, `screen_target`).
- **Writable paths are allow-listed twice** (config validation + writer): region
  `controls` must be `/controls/base/led` or `/controls/{knobs,faders,rollers}/<n>/led`;
  `screen_backlight_paths` must be `/controls/keys/<0-14>/brightness` or
  `/controls/dial/brightness`. Anything else is rejected — the helper cannot write
  arbitrary state.

## Architecture

- `src/color.rs` — colour math ported from salon-deck (`deck_screen.py`,
  `deck_backlight.py`): luminance, hue-bin dominant colour, band/screen brightness
  clamps, EMA smoother with jump-snap, region extraction on decoded frames.
- `src/ws.rs` — minimal async WebSocket client for `/preview/ws` (hand-rolled RFC 6455
  + base64, same style as the daemon's server side in `preview.rs`).
- `src/source.rs` — `ScreenFrames` (polls the `frame` op per target, decodes the
  base64 JPEG/PNG with the `image` crate) and `Camera` (ffmpeg rawvideo pipe,
  `kill_on_drop`, respawn backoff).
- `src/writer.rs` — latest-wins offer slot drained at `writer_hz` as ONE `set`
  transaction per frame (port of salon-deck's `ColourWriter`: unchanged values
  skipped, ≤ `max_sets_per_frame` per drain, remainder stays pending).
- `src/pipeline.rs` — the tick: sample each target once, per-region extract + smooth +
  brightness, offer one plan.
- `src/main.rs` — the binary (tokio multi-thread runtime).

Pipeline fidelity: the salon-deck ambilight path is `_band_capture` →
`band_colors(columns=5)` → `BandSampler` (alpha 0.35, jump>60 snap) →
`band_step` at ≤8 Hz → `ColourWriter.offer(band[-1], band_brightness(band))` →
`write_frame` (base/led + one path per led-zone kind + keys/0 & dial brightness,
skip unchanged, ≤3 calls). The Rust port keeps the same math and the same
latest-wins/skip-unchanged/capped-writes discipline, but batches each frame into a
single transaction and runs off the consumer's event loop.

## Tests

- Unit: colour extraction on synthetic JPEG/PNG (solid colour survives JPEG q90,
  band splits left/right, dominant hue vs grey fallback), smoother blend/jump-snap,
  brightness clamps, base64, config validation/allow-list (`cargo test -p ds-ambilight`).
- Integration (`tests/vdev.rs`, skips when no vdev daemon is reachable): pushes a
  synthetic PNG to the vdev over the stream socket, runs one pipeline tick, and
  asserts `/controls/base/led`, `/controls/knobs/{0,1}/led` and the screen
  backlight paths change to match the frame — then pushes a split frame and asserts
  the band splits. Restores the previous LED values afterwards.

## CPU

Measured on the vdev demo (port 39955), 10 Hz poll + 20 Hz writer, one core:

| build | scenario | %CPU |
|---|---|---|
| debug | steady frame | ~14.9% |
| release | steady frame | **0.80%** |
| release | changing frame @ 7 fps (worst case: re-decode + LED writes every tick) | **0.70%** |

The python pipeline did the same capture/decode/extract inside the salon-deck asyncio
loop (PIL per capture); as a standalone Rust process the same work costs well under 1%
of one core in release, and nothing of it runs in any other process's loop.
