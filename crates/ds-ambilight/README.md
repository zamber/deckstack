# ds-ambilight — ambilight/backlight helper (DS-151)

A separate process that turns video into deck light. It reads deck **screen frames**
from the daemon's read-only `/preview/ws` `frame` op (~10 Hz), the **bottom stripe of
the monitor** via a screen capture (DS-184), or a **camera** via an `ffmpeg` rawvideo
pipe, extracts per-region colours, smooths them over time, and writes
**LED/backlight state paths** through the daemon control socket.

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
  "source": "screen-frames",            // "screen-frames" | "screen" | "camera"
  "preview_port": null,                  // null → read <data-dir>/http.port
  "poll_hz": 10,                         // frame poll rate
  "targets": ["keys"],                   // frames to poll: "keys" | "dial" | "key:N" | "screen"
  "assignments": [                       // DS-159: frame region → LOGICAL light target
    { "frame": "keys", "rect": [0,0,1,1], "mode": "dominant", "brightness": "luminance",
      "selector": { "kind": "base" } },
    { "frame": "keys", "rect": [0,0,1,1], "mode": "band", "columns": 3, "brightness": "peak",
      "selector": { "kind": "knobs", "order": "by_grid_x" } },
    { "frame": "keys", "rect": [0,0,1,1], "mode": "average",
      "selector": { "kind": "keys", "slot": "2-3",
                    "order": "by_distance_to_cell:[2,1]",
                    "palette": { "colors": ["#ff8800", "#00ff88"] },
                    "source_region": { "frame": "keys", "rect": [0,0,0.5,1], "mode": "average" } } }
  ],
  "smoothing_alpha": 0.35,
  "jump_threshold": 60,
  "change_threshold": 8,
  "min_led_brightness": 4,
  "min_screen_brightness": 18,
  "screen_backlight_paths": ["/controls/keys/0/brightness", "/controls/dial/brightness"],
  "writer_hz": 20,
  "max_sets_per_frame": 3,
  "max_writes_per_sec": 10,              // DS-165 hard cap: set ops per rolling second
  "brightness_step": 5,                  // DS-187: quantize backlight brightness to steps of 5
  "brightness_min_delta": 2,             // DS-187: write only on a >= 2 point quantized jump
  "brightness_hysteresis": 2,            // DS-190: keep the last bucket while the RAW value stays
                                         // within 2 of the raw value that produced it (kills
                                         // boundary oscillation: 57/58 at the 55/60 edge)
  "watch": {                             // DS-165 live config reload
    "enabled": true, "poll_ms": 250, "min_interval_ms": 500
  },
  "camera": { "device": "/dev/video0", "width": 640, "height": 480, "fps": 10 },
  "screen": { "stripe": 0.08, "fps": 5, "width_bands": 0,   // DS-184/DS-188, source "screen"
              "backend": null,                            // optional explicit backend (kmsgrab only via this)
              "reprobe_secs": 10, "black_ticks": 5,       // DS-189 boot-race re-probe / black-streak
              "kwin_method": "active-screen",             // DS-191: "active-screen" | "workspace" | "screen:DP-1"
              "blacklist_secs": 300 }                     // DS-191: blacklist a black backend this long
}
```

### Assignments and selectors (DS-159)

Each entry of `assignments` (legacy key `regions` still accepted) maps a **frame
region** (`frame`/`rect`/`mode`/`columns`/`brightness`, exactly as before — or a
`source_region` nested in the selector, which overrides them) to either:

- `controls`: concrete LED paths (legacy form; validated against the allow-list), or
- `selector`: a **logical light target resolved against LIVE placement**
  (`/devices[].placement` + `deck/device/<serial>/placement` events):

```jsonc
{ "kind": "knobs" | "faders" | "rollers" | "dial" | "keys" | "base",
  "slot": "1-2-3",                       // optional: pin the exact connector
  "order": "by_grid_x" | "by_grid_y"                       // sort resolved targets
           | "by_distance_to:<kind|slot>"
           | "by_distance_to_cell:[c,r]",
  "palette": "gradient" | { "colors": ["#ff8800", …] },    // colours across the ordered targets
  "source_region": { "frame": "keys", "rect": [0,0,1,1], "mode": "band", "columns": 3 } }
```

- `kind` picks the module: `knobs`/`faders`/`rollers` → `/controls/<kind>/<0..n>/led`
  (3/5/2 controls), `keys` → `/controls/keys/<0-14>/brightness`, `dial` →
  `/controls/dial/brightness`, `base` → `/controls/base/led` (placement-independent).
- `slot` pins one connector; without it every connected, placed module of the kind is
  selected. **Reattach/reseat/orientation therefore remap the lights automatically:**
  placement events are pooled ~75 ms (one `/devices` resync per burst, the DS-128
  debounce pattern) and every selector is re-resolved; stale/disconnected serials
  drop, one module per connector is enforced, and the writer is invalidated so the
  new paths are written even when the colour did not change.
- `order` sorts the resolved control paths by their grid cell (module origin +
  rot-aware local cell): by grid x/y, or by distance to another module's centre, to a
  connector cell, or to an explicit cell. Band columns then land left-to-right on the
  grid, and palettes run along the order.
- `palette`: `"gradient"` ramps the source colour 35%..100% along the ordered targets;
  `{"colors": […]}` cycles the listed colours. Without a palette, average/dominant
  paint all targets the same and band requires `columns ==` target count.
- A selector that does not resolve (no such module/slot, module unplaced/disconnected,
  band/count mismatch) is logged and **writes nothing** for that assignment.

- **Writable paths are allow-listed twice** (config validation + writer): selector
  results must land on `/controls/base/led`, `/controls/{knobs,faders,rollers}/<n>/led`
  or `/controls/{keys/<n>,dial}/brightness`; `screen_backlight_paths` is backlight-only.
  Anything else is rejected — the helper cannot write arbitrary state.

### Position-aware bands and rotation (DS-181)

With `"order": "by_grid_x"` (alias `"by_grid_x_bands"`) and `"mode": "band"`, the
i-th of N resolved modules (ordered by facing grid column) gets the i-th of N
horizontal bands of the source frame: facing band i is rect `[i/N, 0, 1/N, 1]`.

### The `screen` frame (DS-184)

With `"source": "screen"` the pipeline samples the monitor's bottom stripe (default
bottom 8% of the primary output, `screen.stripe`) instead of the deck panel. The
stripe is facing-oriented, so `"frame": "screen"` band rects use rot 0 and
`order: "by_grid_x"` maps the i-th module by facing grid column to the i-th of N
horizontal stripe bands: deck-left = screen-left, because the deck sits directly
under the monitor. `screen.width_bands` overrides the band count for non-grid-x
band assignments on the screen frame. This drives the base rim, knob bands, and
the dial/keys screen brightness from what is actually on the monitor.
The grid column encodes facing x in both base orientations (the daemon transposes
the grid when the base is vertical), so deck-left = screen-left. The source frame
is raw module-local, so each facing band rect is mapped into raw frame coords by
the source module's placement `rot` (`rotate_rect_facing_to_raw`, same
CCW-positive convention as the selector's cell rotation): at rot 90 band 0 is the
raw bottom strip, at 180 the raw right strip, at 270 the raw top strip. gradients apply across the ordered modules: with per-target band colours each module
keeps its own band hue and the gradient is the brightness ramp across the order (with a
single source colour the old behaviour is unchanged: one hue, ramped). Other modes (average /
dominant) and other orders keep the single-region behaviour.

Placement events (including a keys `rot` change) re-resolve all selectors and
invalidate the writer: the resolve signature now includes each assignment's
source-frame rot, so even unchanged target paths are re-sent after a rotation.

### Writing the config atomically (salon-ui contract)

`ambilight.json` is written by salon-ui **atomically: write a temp file in the same
directory, fsync, then `rename(2)` over `ambilight.json`** — readers either see the old
or the new complete document, never a torn one. A running helper polls the file
(`watch.poll_ms`) and reloads only when the content hash actually changed and at
least `watch.min_interval_ms` passed since the last reload (DS-165) — an identical
rewrite is a no-op, and a storm of rewrites cannot cause more than one reload per
min-interval. Never truncate-write the file in place.

`ds-ambilight --dump-config` prints the effective config (the new `assignments` schema);
`ds-antilight --resolve` prints every selector resolved against the current live
placement (handy to debug a seating).

## Architecture

- `src/color.rs` — colour math ported from salon-deck (`deck_screen.py`,
  `deck_backlight.py`): luminance, hue-bin dominant colour, band/screen brightness
  clamps, EMA smoother with jump-snap, region extraction on decoded frames.
- `src/ws.rs` — minimal async WebSocket client for `/preview/ws` (hand-rolled RFC 6455
  + base64, same style as the daemon's server side in `preview.rs`).
- `src/source.rs` — `ScreenFrames` (polls the `frame` op per target, decodes the
  base64 JPEG/PNG with the `image` crate), `Camera` (ffmpeg rawvideo pipe,
  `kill_on_drop`, respawn backoff), and `ScreenSource` (DS-184/DS-188/DS-191: captures the
  bottom stripe of the screen). Backend detection runs at startup in this order:
  (a) Wayland + KWin -> `kwin-screenshot`: one `org.kde.KWin.ScreenShot2` D-Bus call
  per sample on the unique bus name owning that well-known name (the well-known
  `org.kde.KWin` belongs to kwin_wayland_wrapper and does not export it), passing a
  pipe write-end as the `h` argument; the image (raw or PNG, per the reply) is cropped
  to the bottom stripe in Rust. The capture **method** is `screen.kwin_method`:
  `"active-screen"` (default, `CaptureActiveScreen` — on the 2026-12-06 KWin build
  `CaptureWorkspace` returns a complete but 100 % all-zero buffer, DS-191),
  `"workspace"` (`CaptureWorkspace`), or `"screen:<output>"` (`CaptureScreen`, e.g.
  `"screen:DP-1"`); all three share the same reply shape, so one parser serves them.
  (b) other Wayland -> `ffmpeg -f pipewire` when the demuxer exists. (c) X11 session
  -> `ffmpeg -f x11grab`. kmsgrab is only selectable via `screen.backend` (explicit
  last resort). DS-194: KWin capture is detected via the user bus (bus-name
  ownership of `org.kde.KWin.ScreenShot2`), not via session env, so an early-boot
  start without `XDG_SESSION_TYPE`/`WAYLAND_DISPLAY` still finds `kwin-screenshot`. The XWayland root on KDE Wayland is black, so x11grab is never a
  Wayland candidate (neither initial nor fallthrough). ffmpeg pipe backends crop
  with `crop=iw:ih*stripe:0:ih*(1-stripe)`; geometry from `wlr-randr`/`xrandr`.
  DS-191 fallthrough: when a running backend yields `screen.black_ticks` consecutive
  all-black stripe frames it is **blacklisted for `screen.blacklist_secs`** and the
  next unblacklisted candidate is probed (Wayland: kwin -> pipewire); expired
  blacklist entries become eligible again; if all candidates are blacklisted the
  source keeps re-probing every `screen.reprobe_secs` and logs that once per
  blacklist window. "Found" means non-black: `screen backend found` /
  `probe.mark_found()` fire only after a frame with stripe luminance >= BLACK_LUM.
  The black-streak WARN is rate-limited to once per 60 s per backend. If no backend
  works it warns once and falls back to the keys panel frames).
- `src/writer.rs` — latest-wins offer slot drained at `writer_hz` as ONE `set`
  transaction per frame (port of salon-deck's `ColourWriter`: unchanged values
  skipped, ≤ `max_sets_per_frame` per drain, remainder stays pending). DS-187:
  numeric backlight paths (`/controls/keys/<n>/brightness`, `/controls/dial/brightness`)
  are quantized to `brightness_step` (rounded to nearest; the min-screen floor is quantized too)
  and written only when the quantized value moved at least `brightness_min_delta`
  from the last written value, so ±1-2 capture noise in the source frames cannot
  flicker the deck backlight in a loop. LED colour values keep the
  `change_threshold` compare. DS-190 adds hysteresis on top: the writer remembers
  the RAW value behind each written bucket (`last_raw`) and keeps the bucket while
  the new raw value is within `brightness_hysteresis` (default 2) of it, so a stripe
  luminance hovering at a step boundary flips nothing (0 writes), while a real move
  beyond the margin re-quantizes and writes once (min_delta still applies).
- `src/placement.rs` — DS-159 placement client: subscribes `/devices` +
  `/deck/device/*` on the control socket, pools events 75 ms per burst, does ONE
  `get /devices` resync per burst (after a subscribe handshake so nothing is missed),
  and republishes a versioned `PlacementMap` (serial → kind/slot/connection/placement).
- `src/selector.rs` — the selector engine: parse + resolve selectors against the live
  map (kind/slot pin, grid-x/y/distance ordering with rot-aware cells, palettes,
  duplicate-slot rejection) and map extracted colours onto the resolved paths.
- `src/log.rs` — leveled logger (DS-165): level from `RUST_LOG` (default info), a
  hot-path rate self-check (>100 hot lines per 60 s mutes debug/info for the next
  60 s and emits one warning), warn/error never rate-limited.
- `src/watch.rs` — config file watcher (DS-165): poll + content-hash no-op skip +
  min-interval between real reloads.
- `src/pipeline.rs` — the tick: re-resolve selectors when the placement version moved
  (+ writer invalidate), sample each target once, per-region extract + smooth +
  brightness, colour→path mapping, offer one plan.
- `src/main.rs` — the binary (tokio multi-thread runtime; `--resolve` prints the
  resolved selectors).

Pipeline fidelity: the salon-deck ambilight path is `_band_capture` →
`band_colors(columns=5)` → `BandSampler` (alpha 0.35, jump>60 snap) →
`band_step` at ≤8 Hz → `ColourWriter.offer(band[-1], band_brightness(band))` →
`write_frame` (base/led + one path per led-zone kind + keys/0 & dial brightness,
skip unchanged, ≤3 calls). The Rust port keeps the same math and the same
latest-wins/skip-unchanged/capped-writes discipline, but batches each frame into a
single transaction and runs off the consumer's event loop.

### Control-socket reconnect and daemon restarts (DS-183, DS-192)

The writer owns its control-socket connection with DS-183 resilience: on an io-like
error it reconnects (hello + auth + resubscribe), retries the op once, and backs off
2 s → 30 s on repeated failure (one warn per outage, never per tick); a 30 s watchdog
proactively re-establishes a connection whose last successful round-trip is stale.
DS-192 closes the resync gap on top: the daemon rebuilds `/controls` from client
writes only, so after a **daemon restart every LED/backlight path is gone until
re-written** — and until then the device firmware runs its built-in default (the
rainbow-cycling backlight seen after the 2026-12-17 reboot). A successful reconnect
therefore also clears the writer's skip-unchanged cache (`last` and the DS-190
`last_raw` hysteresis map), so the next drain re-sends every tracked value exactly
once — announced with a single info line (`control reconnected; re-sending N
tracked value(s)`), never per value (storm rules DS-163..166). Config/placement
changes still force the same resync via `invalidate()`.

## Tests

- Unit: colour extraction on synthetic JPEG/PNG (solid colour survives JPEG q90,
  band splits left/right, dominant hue vs grey fallback), smoother blend/jump-snap,
  brightness clamps, base64, config validation/allow-list, DS-191 `kwin_method`
  parsing/validation, blacklist add/expiry/skip + Wayland fallthrough order
  (kwin blacklisted -> pipewire next), the WARN rate gate, and a
  `ScreenSource::sample` test driving black-then-bright frames through the
  `DS_AMBILIGHT_SCREEN_CMD` hook (blacklist advance + found-only-on-luminance) (`cargo test -p ds-ambilight`).
- Integration (`tests/vdev.rs`, boots a PRIVATE ds-vdev + real `ds-daemon --preview`
  on a temp dir; skips when the daemon binary is not built):
  - `selectors_resolve_and_drive_leds_end_to_end` — selectors resolve against the
    solved placement (base → `/controls/base/led`, faders band of 5 ordered by grid x,
    keys pinned at slot `2-3` → 15 brightness paths, unplaced knobs → unresolved), a
    warm frame lands on the base + fader LEDs, and a split frame splits the band
    left/right on the grid;
  - `placement_move_orientation_replug_remap_selectors_live` — drives the vdev ctl:
    `orientation vertical` transposes the grid to 4×6 and selectors re-resolve;
    `move keys 3-1` drops the slot-pinned selector, makes knobs placeable (selector
    appears), drops faders (overlap), and a new frame colour lands on the knobs ring;
    moving back re-resolves; `replug` drops and restores the mapping via the pooled
    resync;
  - `event_storm_is_pooled_change_only_and_capped_ds165` — DS-165: 100 rapid `move`
    events pool into <= 2 re-resolves with 0 per-event info lines; 50 identical events
    -> <= 1 re-resolve and exactly 0 info lines; with `max_writes_per_sec = 2` the
    writer drops+counts excess writes (never a write storm).
  - unit: `watch` (identical rewrite is a no-op, changed content reloads once past the
    min-interval, broken config reported once), `log` (level filtering, rate
    self-check mutes after 100 hot lines/60 s with exactly one warning, warnings never
    trip it), `placement::burst_resync_count` (50 events 1 ms apart -> exactly 1
    resync; events beyond the 75 ms window -> one resync each).

## Operations — storm safeguards (DS-165)

After the DS-163 event-storm incident (~850 DEBUG lines/min while idle from per-event
logging + watcher re-fires), the helper is storm-proof by construction:

- **Logging**: level comes from `RUST_LOG` (default **info**; the hot path never logs
  per-event at debug). Re-resolution is logged at info **only when the resolved target
  set changed**, and a placement burst logs once per burst at debug (info only when the
  map changed). Self-check: if more than **100 hot lines (debug/info) land in any 60 s
  window**, the hot path is muted for the next 60 s and a single warning is emitted;
  warn/error are never rate-limited. Measured idle log rate after DS-165: **0
  lines/min** at info (startup lines only) vs ~850 lines/min before.
- **Config watch**: identical rewrites are a content-hash no-op (tested); real changes
  reload at most once per `watch.min_interval_ms` (default 500 ms) — never more than
  once per content change.
- **Writer**: unchanged values are still skipped, and a hard cap of
  `max_writes_per_sec` (default **10**) set-ops per rolling second drops (and counts in
  `dropped`, retried later) anything beyond — a flapping placement cannot turn into a
  write storm. DS-187: numeric backlight paths are additionally quantized to
  `brightness_step` (default **5**) and only written on a `brightness_min_delta`
  (default **2**) quantized jump, so capture noise on a static screen produces zero
  writes after the first (measured: 50 noisy ticks, 0 writes; before, every ±1-2
  jitter wrote).
- **Placement pool**: device events are pooled 75 ms of quiet per burst → one
  `/devices` resync per burst, one re-resolve per pool window (tested with 50/100-event
  bursts).
- **systemd**: `ds-antilight.service.example` ships `Environment=RUST_LOG=info` plus
  `RateLimitIntervalSec=30s` / `RateLimitBurst=200` (the DS-163 storm-guard drop-ins
  folded into packaging) as a journal-level backstop, and
  `After=deckstack.service dbus.service graphical-session.target`. DS-189: the screen
  source re-probes every `screen.reprobe_secs` (default 10 s) while no capture backend
  exists and re-probes after `screen.black_ticks` (default 5) consecutive all-black
  stripe frames, so a boot race (helper up before KWin/session bus) heals itself; the
  `After=` ordering just avoids the race in the first place. DS-191: a backend that
  fires the black-streak is blacklisted for `screen.blacklist_secs` (default 300 s) and
  the next candidate is probed instead (Wayland: kwin -> pipewire, never x11grab —
  the XWayland root is black), so a broken capture method (KWin `CaptureWorkspace`
  all-zero buffer) can no longer flap the probe loop; the default KWin method is
  `CaptureActiveScreen` (`screen.kwin_method`). "Found" is only declared on a
  non-black frame (stripe luminance >= BLACK_LUM), the black-streak WARN fires at
  most once per 60 s per backend, and the all-blacklisted state is logged once per
  blacklist window — never per tick.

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
