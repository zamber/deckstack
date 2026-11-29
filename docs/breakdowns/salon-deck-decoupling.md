# Breakdown: DS-150 + DS-153 — salon-deck decoupling and a GPU-capable renderer behind the daemon API

**Date-stamped 2026-11-29.** This document is a **design doc only**: it implements
nothing and changes no code outside this file. It covers two tickets in one pass —
**DS-150** (decouple the salon-deck monolith into module surfaces that consume the
deckstack API) and **DS-153** (move keys/dial frame rendering out of the Python loop
into a GPU-capable Rust renderer process behind the daemon API). Per this round's
instruction the DS-153 plan lives in §3 of this file instead of a separate
`docs/breakdowns/gpu-renderer-intermediary.md`; the DS-153 ticket's acceptance list
(options a/b/c, wire/format, rate budget, no-HID rule, recommendation) is satisfied
by §3 + §4.

**Standing rules this design obeys** (`docs/10-architecture.md` §1/§4): one
`ds-daemon`; every other component is an unprivileged peer that talks to the daemon
over the Unix control socket (`daemon.sock`, NDJSON), the binary frame plane
(`stream.sock`, DSF1), or the `/preview` HTTP+WS debug surface. **Only `ds-daemon`
opens the MasterHub HID.** No peer opens hidraw, and no two peers share a hardware
resource.

## 0. Inputs and current state

- Monolith under change: `repos/salon-deck-ports/salon-002-ds112-port` (branch
  `salon-002-ds112-port`, commits `a91e9f8` SALON-002 port → `c244af8` DS-140 live
  deploy). One process, `salon_deck.py` (~2281 lines): the `Daemon` class owns the
  watcher threads plus the backlight / band / dial / state / preview / visual loops;
  `Deck.repaint()` composes one 480×272 `panel.png` and pushes it with
  `ds set /controls/panel/image --file`; the dial screen is a separate 240×240
  `dial.png` pushed over a persistent DSF1 `FrameStream` on `stream.sock`
  (target `dial`); `ColourWriter` is the coalesced LED writer; `deck_placement.py`
  (~840 lines) carries its **own solver port** plus the DS-128 `DeviceEventPool`
  (75 ms debounce, one apply pass per flap burst); `deck_ui.py` is the Pillow CPU
  canvas; `deck_map.py` serves a read-only map page on 127.0.0.1:8766;
  `deck_screen.py` samples the screen via KWin `ScreenShot2` over **one long-lived
  session-bus connection** (not `/dev/video*`); `deck_backlight.py` holds the
  hue/screen/auto modes. Deployed as `salon-deck.service` (systemd user unit,
  `Restart=always`), currently running the pinned worktree; pre-DS-140 unit backup at
  `~/.config/systemd/user/salon-deck.service.pre-ds140`.
- Reference architecture: `docs/reviews/2026-11-29-deckstack-vs-hubdeck-architecture.md`
  §4 gaps 2/3/5 (DS-150/151/153) — hubdeck's one-process-per-plugin model
  (`repos/hubdeck-upstream/ARCHITECTURE.md`) is the shape reference; its GPU engine
  (`app/src-tauri/src/engine/gpu.rs`, 519 lines wgpu/WGSL; CPU reference
  `engine/canvas.rs`, 4166 lines; bench journal `docs/LIVING-DECK.md`) is the renderer
  reference.
- Dependency: **DS-149** (placement solved in the daemon). Until DS-149 is deployed the
  UI app keeps `deck_placement.py` behind an env flag defaulting to the DS-149 path
  when available (DS-150 ticket §3).

### The DS-149 placement API this design consumes (normative shape)

- Placement logic lives in crate `ds-device`, new module `src/placement.rs`; the
  matrix is embedded from `crates/ds-device/assets/placement-matrix.json` (generated
  copy of `docs/discovery/salon-001/placement-matrix.json`;
  `tools/gen_placement_matrix.py --sync-crate` writes it and `--check` fails on
  drift). The solver is ported from `tools/placement_solver.py` with connector-cell
  semantics: matrix `(col,row)` is the module's outward connector cell, top-left
  derived per kind footprint + rot; footprints keys 4×3, knobs 2×2, dial 2×2,
  rollers 1×4, faders 2×4; ≥1 cell must be on the base slab; no overlaps; greedy
  largest-first with deterministic tie-breaks.
- Base orientation from the tilt switch: horizontal → grid 6 cols × 4 rows; vertical
  → transpose `(c,r)→(r,5-c)`, `rot→(rot+90)%360`, grid 4×6 (DS-137 camera-verified).
- `/devices` entries gain `"placement": {"col":int,"row":int,"rot":0|90|180|270,
  "grid":{"cols":int,"rows":int},"base":"horizontal"|"vertical"} | null` (null when
  unplaceable or disconnected; add `"placement_reason"` when null and known).
- New bus topic `deck/device/<serial>/placement`, payload
  `{"kind","slot","placement":{...}|null,"reason"?}`, emitted on connected / moved /
  base-orientation change. `/preview/api/state` passes `/devices` through unchanged;
  preview `hello` already advertises `/devices` and `/deck/device/*`.
- rot semantics: CCW-positive degrees; SVG consumers use `rotate(-rot)`. The platform
  streams each screen's raw frame **unrotated**; the **consumer** rotates per
  `placement.rot` (split of responsibility, DS-152 consumer doc).

## 1. Target process split (DS-150)

```
┌──────────────┐   HID (sole owner)   ┌──────────────────────────────┐
│  MasterHub   │◄────────────────────►│  ds-daemon (unchanged)       │
│  M032LE etc. │                      │  control sock + stream.sock  │
└──────────────┘                      │  + /preview HTTP/WS          │
                                      └──────────▲──────────▲────────┘
        daemon API only (no HID, no shared files except config)│
        ┌─────────────────────────────┐   ┌────────────────────┴──────┐
        │ salon-ui (thin python app)  │   │ ds-ambilight (rust bin,   │
        │ deck map + bindings +       │   │  DS-151): capture → colour│
        │ keys/dial screen driving    │   │ → /controls/*/led via API │
        └─────────────────────────────┘   │ owns the camera/capture   │
                                          └───────────────────────────┘
        ┌─────────────────────────────┐
        │ ds-render (rust, optional,  │  ← DS-153, §3; owns the keys/dial
        │  wgpu canvas)               │     canvas, python sends content
        └─────────────────────────────┘     only; frames via frame plane
```

| Process | Owns | Talks to | Never touches |
|---|---|---|---|
| `ds-daemon` (existing, untouched by DS-150) | MasterHub HID, state, frame plane, placement (DS-149) | all peers | — |
| **salon-ui** — thin Python UI app | deck map view (`deck_map.py`), bindings/dispatch, **keys panel + dial screen driving**, dial menu state, favourites cache | daemon control socket + `stream.sock` + `/preview/ws`; placement from `/devices/*/placement` + `deck/device/<serial>/placement` | HID, hidraw, camera, solver (post-DS-149) |
| **ds-ambilight** — Rust bin (DS-151, `crates/ds-ambilight`) | ambilight: frame/camera capture → band colours → LED state | daemon API only: reads frames (`/preview/ws` frame op / stream socket) or spawns `ffmpeg -f v4l2` for a camera, writes `/controls/{base,knobs,faders}/led` | HID/hidraw; no second camera owner |
| **ds-render** — optional Rust renderer (DS-153, §3) | keys panel 480×272 + dial 240×240 canvas, GPU effects | daemon frame plane (push `keys`/`dial`) + control socket for content state | HID; no direct device writes |

### What stays interlocked in the UI app, and why

**Keys + dial screen driving stay in one UI app** (one 480×272 keys panel, the dial
screen separate) — this is explicitly allowed by the DS-150 ticket and the review
§4 gap 2. Justification: the dial menu, the key tiles and the map are one visual
object — the same state (active window, favourites, bindings, placement rev) drives
all three, and splitting them would re-create over IPC the coupling the UI already
has for free in-process. The interlock is a *content* interlock, not a *pixel*
interlock: with DS-153 the pixel work moves to `ds-render`, but the UI app still
decides *what* each screen shows and in what order (menu navigation, badge feedback,
repaint triggers from the DS-128-style event pool). The map server may later move
into `ds-render` or the preview webapp, but that is not required for the split.

### IPC and hardware-locking rules (normative for the split)

1. **All inter-process communication goes through the ds-daemon API** — Unix control
   socket (NDJSON), `stream.sock` (DSF1 frame plane), `/preview` HTTP+WS. Peers never
   open sockets to each other.
2. **No direct HID from any salon-deck surface.** Only `ds-daemon` opens the MasterHub
   HID; grep-auditable (`grep -rn "hidapi\|hidraw\|/dev/hid" salon-*` must be empty).
3. **No shared files except config.** State flows through the daemon; the only files
   peers share are read-only config (e.g. `config.json`, icon/font assets) and each
   process's own state dir under `~/.local/state/<name>/` (backlight mode today).
4. **Camera/capture ownership: exactly one helper — ds-ambilight.** The capture
   source (KWin `ScreenShot2` on the session bus today; optionally a `/dev/video*`
   webcam read via an `ffmpeg` child in DS-151) is opened by ds-ambilight alone and
   **released on stop** (close the session-bus connection / kill the ffmpeg child on
   SIGTERM, verified by a second capture attempt succeeding). No other surface —
   UI app, renderer, map — may sample the screen or camera; if they need pixels they
   subscribe to frames through the daemon.
5. The renderer (DS-153) is a peer like any other: no hidraw, only the daemon socket
   and frame plane.

## 2. Migration from the monolith (`a91e9f8..c244af8`) to the split

All steps happen in the salon-deck worktree `repos/salon-deck-ports/salon-002-ds112-port`.
Each step is independently verifiable and reversible; **behavior must stay identical**
(same screens, same LED effects, same bindings) at every step. Tests use fakes against
the vdev (`target/debug/ds-vdevctl --socket /tmp/ds121-demo/vdev.sock`, preview port
39955); live verification is read-only and any `salon-deck.service` restart is a
separate, owner-approved deploy step — never touch the deckstack daemon.

| # | Step | Verify | Rollback |
|---|---|---|---|
| M1 | **Extract the ambilight pipeline out of the asyncio loop into its own module boundary** (`deck_backlight.py` + `deck_screen.py` behind an interface), still same process, still writing LED via `ds set`. | `python3 -m unittest discover -s tests` green (205 tests at DS-140); vdev: band colour changes after a pushed frame. | revert commit; unit is `Restart=always`. |
| M2 | **Freeze the placement interface**: define the `PlacementSource` abstraction in the UI app — today backed by `deck_placement.py` (local solver + DS-128 pool), ready to be backed by the DS-149 API. Env flag `SALON_PLACEMENT=local\|daemon`, default `local` until DS-149 deploys. | both backends pass `tests/test_placement.py` (38 tests) against vdev `move`/`replug`/`orientation`. | flag back to `local`. |
| M3 | **Deploy DS-149 in the daemon** (other ticket; here only consume it): switch default to `daemon`, read `/devices/*/placement` + subscribe `deck/device/<serial>/placement`; keep the DS-128-style pooling semantics (one apply pass per burst) on top of the daemon topic. | on vdev, map + panel follow `move`/`replug`/`orientation` within one event round-trip; `/state.json` rev bumps once per burst. | `SALON_PLACEMENT=local`; then delete the local solver only after a full live soak. |
| M4 | **Split the process**: `salon-deck.service` → `salon-ui.service` (thin app: map + bindings + screens) and, when DS-151 lands, `ds-ambilight.service` (rust). Until DS-151, the extracted ambilight module may run as a subprocess of the UI app **behind the same interface**, so the service split is a one-line unit change later. | two units, MainPID stable, no HID fds in either (`ls /proc/<pid>/fd \| grep hid` empty), screens + LEDs unchanged on vdev and live (read-only check). | restore `~/.config/systemd/user/salon-deck.service.pre-ds140`, `systemctl --user daemon-reload && restart salon-deck`. |
| M5 | **Swap the Python ambilight for ds-ambilight** (DS-151) once its crate is green on vdev; camera released on stop verified. | LED state tracks a known-colour pushed frame within the configured rate (`ds get /controls/base/led`); capture resource free after `systemctl --user stop ds-ambilight`. | disable `ds-ambilight.service`, re-enable the in-app module (M1 interface). |
| M6 | **Optional DS-153**: move pixel rendering to `ds-render` (§3), UI sends content only. | §3 acceptance (frames on `keys`/`dial` targets identical within tolerance, fallback path works). | `DS_RENDER=off` env → UI renders locally as today. |

**Global rollback path:** the pre-DS-140 restore path is the documented one — restore
`~/.config/systemd/user/salon-deck.service.pre-ds140`, point ExecStart back at the main
salon-deck checkout (master), `systemctl --user daemon-reload && restart salon-deck`.
Every intermediate state above must itself be restorable to the previous step by a
single commit revert, so M4's unit swap can never strand a half-migrated install.

## 3. DS-153 renderer plan

**Question** (DS-153 ticket): should keys/dial screen rendering move into a separate
Rust renderer process that owns the canvas (Python UI only sends content as state), into
the daemon's frame plane, or stay in the UI app?

### 3.1 Options

| Option | Shape | Pros | Cons |
|---|---|---|---|
| **(a) separate Rust renderer process** (`ds-render`, wgpu) — *recommended* | owns the keys 480×272 panel + dial 240×240 canvas; consumes content state + placement; pushes frames via the daemon frame plane | mirrors hubdeck's proven gpu.rs model; pixel work leaves the Python loop entirely; one peer per job (`ARCHITECTURE.md` plugin model); testable on vdev; CPU fallback trivially selectable | one more process + one more frame hop (content → renderer → daemon → device) |
| (b) renderer inside ds-daemon's frame plane | daemon composes frames from state | no extra process; shortest path to device | bloats the daemon (the component that must stay lean and HID-serializing); mixes policy (what to draw) into the platform; DS-153 ticket explicitly lists this as an alternative, not the default |
| (c) status quo — consumer-local rendering | salon-ui Pillow CPU canvas (`deck_ui.py`) pushing panel.png/dial.png | zero migration; works today | CPU strain in the app loop (the DS-145/DS-151 observation); no GPU effects; every consumer re-implements rendering (the 3-solver problem, but for pixels) |

**Recommendation: (a)**, with (c) as the permanent fallback (see env switch below). (b)
remains possible later if the renderer turns out to be daemon-shaped, but it should not
be the first move.

### 3.2 Renderer shape (mirroring hubdeck `gpu.rs`)

- wgpu, `Gpu::get()`-style one-time init; **WGSL shader layers as data** (hubdeck
  `gpu.rs`: `ShaderLayer` with WGSL prelude, `step`/`under`/`over` pipelines, 64 aux
  `vec4`s, layer ordering as a list — one round trip per run of layers per
  `docs/PERF-AUDIT-0.2.md`). Panel canvas **480×272** for keys; dial screen 240×240 as
  a second canvas/target.
- **Content as state, frames as output.** The Python UI never sends pixels; it sends
  content — icons/labels/text per tile — as state writes, e.g.
  `/controls/keys/<n>/image` (icon id or small bitmap), `/controls/keys/<n>/label`,
  `/controls/keys/<n>/accent`, plus dial-menu state — or a single content-schema blob
  per screen (`/controls/keys/content`, `/controls/dial/content`). The renderer holds
  the canvas, re-composites on content change + `deck/device/<serial>/placement` (rot
  from DS-149: the renderer, as the frame producer, applies `rotate(-rot)`-equivalent
  orientation or leaves frames raw per the DS-152 split — **decision: renderer emits
  raw frames; rotation stays the consumer's job**, consistent with the platform split),
  and pushes the frame to the daemon frame plane (`ds stream push keys …` /
  `stream.sock` DSF1, target `keys` / `dial`).
- **Rate budget vs the device cap:** `keys` is 480×272, output `02 35` idx 0, baseline
  JPEG q80 4:4:4, chunked in 320 B transfers with one writer thread per module
  (`docs/contracts/streaming.md`); per-module send rate ≤ 30 fps (faders 25 fps), device
  cap ≈ 2.1 MB/s, ~24 fps displayed. A static deck screen is push-on-change only, so
  the renderer's steady-state cost is ~0; animated content (dial gauge, band-reactive
  tiles) must stay inside the same budget the UI app respects today.

### 3.3 Prototype bench plan (run when DS-153 is ticketed for implementation, on this machine)

1. wgpu init: expect **0.7–1 s** one-time (`Gpu::get()`), pipelines **3–70 ms** each
   (hubdeck `LIVING-DECK.md`).
2. Effect matrix × CPU vs wgpu, measured here: per-frame ms for the panel canvas —
   text/icons compose (CPU Pillow `deck_ui.Renderer` vs wgpu layer) and a heavy effect
   (full-size ripple/caustics field). Prior on RTX 3060 Ti (Vulkan, wgpu 25): **CPU
   9.1 ms vs GPU 1.5 ms** per frame for the heavy ripple, pictures equal within 1/255;
   CPU 2.2–15.6 ms/frame across effects. Idle GPU ~21 W at 16 fps; bench exe 5.7 MB.
   Not yet checked upstream and to be measured here: iGPUs, Mac/Metal, lost-device
   handling.
3. Record per-frame ms at 480×272 for: static repaint, icon update, label update, dial
   gauge at 10 fps, one full-screen shader effect. Acceptance for adopting GPU: GPU
   per-frame ≤ CPU per-frame on the heavy effects and no regression on static repaints;
   otherwise stay CPU.
4. **Fallback env:** `DS_RENDER_NO_GPU=1` (hubdeck's `HUBDECK_NO_GPU` pattern, `gpu.rs`
   line 40 → `None`) selects the **CPU canvas** (hubdeck `canvas.rs` 4166-line CPU
   reference; deckstack side: the existing Pillow `deck_ui.Renderer`) with identical
   output, so the process always works on machines without a usable GPU.

### 3.4 Where the renderer lives

| Location | Pros | Cons |
|---|---|---|
| **deckstack workspace, e.g. `bins/ds-render` (+ shared crate)** — *recommended* | reusable by any consumer (not just salon-deck); sits next to `ds-ambilight` (DS-151), `ds-vdev`; can share `ds-client`/`ds-protocol` and the DS-149 placement code in `ds-device`; one repo's CI/fmt/clippy gates; the daemon already guarantees it a clean peer API | deckstack repo grows a wgpu dependency tree (wgpu/wgsl are heavy); renderer is opinionated about salon-deck content schema unless the content schema is generic (it should be: `/controls/*` state is generic) |
| salon-side bin (in the salon-deck worktree, Rust next to the Python) | content schema can be salon-specific; no deckstack-repo growth; salon team owns it fully | every future consumer re-implements it; two repos' CI; drifts from the daemon API; the DS-150 file-ownership table reserves the worktree for the Python split |

**Recommendation:** `bins/ds-render` in the deckstack workspace (picked up by the
`bins/*` glob in the root `Cargo.toml`), with a generic content schema over
`/controls/*` so it is not salon-specific; salon-deck then only *sends content*.
DS-151 owns the root manifest this round if a change is needed there; DS-153
coordinates by owning `bins/ds-render/**` only.

## 4. Work items for the implementing round (ticket-sized)

| ID | Work item | Acceptance criteria | File ownership |
|---|---|---|---|
| DS-150.1 | `PlacementSource` abstraction in salon-ui; `SALON_PLACEMENT=local\|daemon` flag, default `local` | both backends green on `tests/test_placement.py` (38) + vdev move/replug/orientation round-trips | salon-deck worktree: `deck_placement.py`, new `placement_source.py`, `salon_deck.py` wiring, tests |
| DS-150.2 | Consume DS-149: read `/devices/*/placement`, subscribe `deck/device/<serial>/placement`, delete local solver after soak | map renders from `/devices/*/placement` alone; vdev events followed within one round-trip; `grep -rn "solve(" deck_placement.py` empty after deletion | salon-deck worktree (as above); daemon side is DS-149's |
| DS-150.3 | Ambilight extraction behind an interface (M1), then service split (M4) with `salon-ui.service` | no hidraw fds in any salon process; tests 205+ green; rollback via `salon-deck.service.pre-ds140` rehearsed once | salon-deck worktree `packaging/`, `deck_backlight.py`, `deck_screen.py`; systemd units in `~/.config/systemd/user/` only as a deploy step |
| DS-150.4 | Swap Python ambilight → ds-ambilight when DS-151 lands | LED tracks known-colour vdev frame within configured rate; camera released on stop; helper < 5 % of one core | salon-deck worktree (disable path) + `crates/ds-ambilight/**` (DS-151) |
| DS-151 | Rust ambilight helper (separate ticket; listed for dependency ordering only) | per its ticket: build/fmt/clippy/test green, no hidapi/libusb in dep tree, vdev e2e | `crates/ds-ambilight/**`, root `Cargo.toml` only if the glob is insufficient |
| DS-153.1 | Renderer prototype bench (§3.3): wgpu init/pipeline/per-frame ms on this machine, `DS_RENDER_NO_GPU=1` CPU path | numbers recorded in a `docs/discovery/` bench note; decision CPU-vs-GPU per §3.3 gate | `bins/ds-render/**` (bench harness may live in `crates/ds-bench`) |
| DS-153.2 | `ds-render` process: content schema over `/controls/keys|dial/*`, wgpu layer renderer mirroring `gpu.rs`, frame push to `keys`/`dial` targets within the §3.2 rate budget | vdev e2e: content write → frame on target within one round-trip; static screens push-on-change only; `DS_RENDER_NO_GPU=1` produces identical frames via CPU canvas; no HID; `cargo fmt/clippy/test` green | `bins/ds-render/**`, `schemas/` only via DS-152 if the content schema needs a contract slot |
| DS-153.3 | salon-ui sends content only (panel.png/dial.png path removed), behind `DS_RENDER=off` fallback | with renderer stopped, `DS_RENDER=off` restores today's behavior exactly; tests + `compileall` green | salon-deck worktree: `deck_ui.py`, `salon_deck.py`, `deck_stream.py` usage |

**Sequencing:** DS-149 → DS-150.1 → DS-150.2 → DS-150.3 → DS-151/DS-150.4 → DS-153.1 →
DS-153.2 → DS-153.3. DS-153 is optional: every step leaves the CPU in-app renderer as a
working fallback.
