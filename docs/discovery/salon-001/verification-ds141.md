# DS-141 verification — frame-stream FPS + event→screen latency (vdev + live), and the two cheap fixes

Date: 2026-11-28 (session ~22:40–23:50 CET). Verifier: Mistral Vibe (deckstack repo).
Scope: measurement harness `clients/preview-web/tests/ds141_fps.py` (new), this document,
`crates/ds-daemon/src/preview.rs` (frame-op encode cache + test), `clients/preview-web/app.js`
(one line: `FRAME_POLL_MS` 140 → 50) + `index.html` (`app.js?v=25`). Ticket DS-141
(`docs/tickets/2026-11-28-frame-fps-measurement.md`).

## 1. Environment and method

- **Harness** (new, committed): `python3 clients/preview-web/tests/ds141_fps.py {poll,latency} …`
  — a stdlib-only minimal RFC 6455 WebSocket client that speaks `/preview/ws` directly.
  - `poll --port P --token T --targets keys,dial --seconds 30 --interval 140`: sends
    `{"id":N,"op":"frame","target":T}` every *interval* ms (140 ms = the shipped app.js
    `FRAME_POLL_MS`) and records every `preview.frame` response: count, inter-response gap
    min/mean/p95/max, response FPS, per-op request→response **RTT**, distinct `sha256` count
    and content FPS (distinct shas over the window).
  - `latency --path … --values v1 v2 … --trials N`: polls fast, runs one `ds set <path> <value>`
    at t0 and reports the time until the first `preview.frame` whose sha256 differs from the
    baseline (event→screen latency as the preview stream sees it).
- **vdev (shared demo)**: `/tmp/ds121-demo`, preview port **39955**, token `dace7377…a7fa6`,
  repo build running since 10:45 (pre-fix binary). Another session (DS-140) was concurrently
  driving `/controls/panel/image` on this demo during the runs, so a **private vdev instance**
  was also started for clean numbers (`/tmp/ds141/demo`: `ds-vdev --socket …/vdev.sock` +
  `ds-daemon run --device virtual:… --data-dir …/demo --preview`, port 41473 pre-fix, 38801
  after rebuilding with the fix; panel image `/tmp/ds141/key.png`).
- **Live deck (read-only)**: URL from `ds-preview-link` at run time → port **37825**, token
  `a3d87b28…e7769` (never hardcoded). Base VERTICAL; connected: base, keys@2-2, dial@1-2-3,
  knobs@4-4, rollers@1-1-4 (faders being reseated by the owner). The owner was actively using
  the deck (the salon app rewrites `/controls/panel/image` ~1.4×/s; 519 `/controls` events
  observed in a 40 s window). The only write made: **one** `ds set /controls/knobs/0/led …`
  (authorized by the ticket), restored immediately afterwards to the exact pre-set value
  (`{"mode":"static","color":"#1d1d20","brightness":42}`, verified by `ds get`). The daemon
  was never restarted; nothing else was touched.

## 2. (a) vdev, 30 s, keys target — frame interval / FPS

Poll `frame keys` every 140 ms for 30 s (app.js-equivalent), count `preview.frame` responses
and distinct shas:

| run | responses | duration | response FPS | gap mean/p95/max (ms) | op RTT mean/p95/max (ms) | distinct sha |
|---|---|---|---|---|---|---|
| shared vdev 39955 (pre-fix binary, ~20 KB panel PNG) | 214 | 29.99 s | **7.17** | 140.1 / 147.0 / 162.4 | **37.2 / 43.4 / 57.7** | 1 (static screen) |
| private vdev 41473 (pre-fix, 2.3 KB key.png) | 215 | 30.0 s | **7.17** | 140.2 / 141.1 / 156.1 | 2.1 / 2.8 / 2.9 | 1 |
| private vdev, poll 25 ms | 1197 | 30.0 s | 39.92 | 25.1 / 26.0 / 32.8 | 2.1 / 2.8 / 8.1 | 1 |
| private vdev, poll 10 ms | 1490 | 15.0 s | 99.41 | 10.1 / 10.9 / 16.2 | 2.0 / 2.7 / 8.3 | 1 |
| private vdev, dial target @140 ms | 214 | 29.99 s | 7.17 | 140.1 / 140.4 / 280.2 | 2.1 / 2.8 / 2.9 | 0 (all `sha256=null` — vdev serves no dial frame, DS-129 §6.1) |

**Reading:** the response stream is exactly the poll interval (gap ≈ 140 ms) → the preview
frame stream is **poll-capped at ~7.2 FPS**, far below the daemon's capability (40–100+ ops/s
for small images; the ws `frame` op itself is cheap). The per-op RTT on the shared demo is
~37 ms because the state-fallback path re-reads + re-decodes + re-encodes the panel PNG on
**every** poll (`PreviewServer::frame_from_state` → `encode_image_file`).

## 3. (b) live deck (read-only), keys + dial, 40 s @140 ms while the owner uses it

| target | responses | response FPS | gap mean/p95/max (ms) | op RTT mean/p95/max (ms) | distinct sha |
|---|---|---|---|---|---|
| keys | 286 | **7.16** | 140.1 / 149.6 / 157.7 | 36.8 / 44.5 / 65.4 | **57** (56 changes) |
| dial | 286 | **7.16** | 140.1 / 149.7 / 278.0 | 37.7 / 45.0 / 174.9 | 1 |

The owner's app rewrites `panel.png` (same state path, new content) ~1.4×/s; every change is
picked up at the next poll. Correlating `ds watch /controls --ndjson` event timestamps with
the observed sha changes (56 changes): **event→changed-frame latency 0.7–145.8 ms, mean ≈ 55 ms**
(= poll phase ≤ 140 ms + ~37 ms re-encode) — all < 500 ms.

Fast-poll probe on live (@20 ms): response FPS 19.1 but **op RTT mean 3.82 s, p95 7.06 s** —
with the ~18 KB panel, 2 targets × 50 polls/s × ~37 ms re-encode saturates the ws handler and
queues unboundedly. This proves the per-op re-encode fallback is the daemon-side bottleneck
that would make simply lowering the poll interval *worse* on live.

## 4. (c) event→screen latency

| run | event | poll | latency to changed-sha frame |
|---|---|---|---|
| vdev (private, pre-fix) | `ds set /controls/panel/image` key.png↔alt.png, 6 trials | 20 ms | 13.5, 16.2, 45.3, 48.2, 49.1, 64.8 ms (mean ≈ 39 ms; small image ≈ 14 ms = poll phase, bigger image adds the one-time re-encode) |
| vdev (private, post-fix) | same, 6 trials | 50 ms (new app.js) | 12.3, 12.7, 12.7, 45.3, 45.6, 48.2 ms (mean ≈ 32 ms) |
| vdev | `ds set /controls/knobs/0/led …`, 4 trials | 20 ms | **no frame change in 10 s windows** (see finding below) |
| live | one `ds set /controls/knobs/0/led {#ff00ff,77}` (restored to `#1d1d20/42` after) | 20 ms, keys+dial | no LED-attributable frame change (keys/dial sha unchanged around the set) |
| live (owner-driven) | owner's `/controls/panel/image` rewrites | 140 ms | 0.7–145.8 ms, mean ≈ 55 ms (see §3) |

**Finding:** the ticket's example event (`/controls/knobs/0/led`) never reaches a screen frame:
`plan_push` maps `/controls/{knobs,faders}/N/led` to `LedColor` device reports only — no image
push, so no preview sha can change (verified on vdev and live). Event→**screen** latency is
therefore measured with image events (above); LED events are an LED-plane write with no
preview-frame counterpart.

## 5. Verdict against the ticket thresholds

- **FPS < 15 → triggered** (7.16–7.17 response FPS everywhere at the shipped 140 ms poll).
  Bottleneck chain, proven by the numbers above:
  1. `app.js FRAME_POLL_MS = 140` caps the preview at ~7.2 FPS although the daemon serves
     40–100+ frame ops/s (poll cap, not daemon push rate — the stream is pull-based; the
     frame plane's latest-wins queues/writer threads are not on this path at all).
  2. `preview.rs frame_from_state` re-encodes the image file on **every** `frame` op
     (~37 ms per op for an 18–25 KB panel) — this is what makes a faster poll expensive
     (RTT 3.8 s @20 ms on live) and would have made fix 1 alone harmful.
- **Event→screen latency > 500 ms → NOT triggered** (vdev 13–65 ms; live mean 55 ms, max 146 ms).

## 6. Cheap fixes applied (only these two)

1. **`crates/ds-daemon/src/preview.rs` — cache the state-fallback frame per target.**
   `frame_from_state` now goes through `frame_from_file`, which caches the encoded
   `(sha256, device-JPEG)` keyed by an identity of `path + mtime + len` (one `stat` per op).
   An unchanged file is served from cache (no read/decode/encode); a **rewritten file with
   the same state path** (the live salon case) still re-encodes because mtime/len change
   (verified: rewriting `/tmp/ds141/live.png` with new content changed the preview sha
   `07b1dedc…` → `4f89a5ea…` without any state change). Post-fix on the private vdev with a
   15 KB noisy panel image: @20 ms poll RTT mean **1.46 ms** (max 38 ms = the single first
   encode), @50 ms poll RTT 1.41 ms — vs 3.8 s mean on live pre-fix.
2. **`clients/preview-web/app.js` — `FRAME_POLL_MS` 140 → 50** (DS-126 requires ≤ 150 ms;
   50 ms = 20 FPS > 15). `index.html` asset bump `app.js?v=24` → `?v=25`. Post-fix:
   20.01 FPS at 50 ms poll, gaps 50.1/50.7/57.2 ms, RTT 1.41 ms.

Not changed (deliberately): `frames/service.rs` (the re-encode fallback lives in
`preview.rs`, not the frame plane; the service queues/writer threads are not on the preview
path and showed no bottleneck), daemon push rate (pull-based preview; device-side image
pushes are rate-limited at 6562 writes/s and were never the constraint).

## 7. Tests

- `cargo test -p ds-daemon --lib`: **225 passed, 0 failed**, including the new
  `preview::tests::frame_op_caches_state_fallback_and_reencodes_on_file_change` (same sha +
  payload on repeat polls; file made unreadable (chmod 000) still serves the cached frame —
  no re-read; rewritten file with bumped mtime re-encodes to a new sha; dial with no image
  still answers `sha256=null`). The `WsClient` test helper was also fixed (it dropped
  over-read bytes past the handshake, which made `ws_streams_state_changes_and_refuses_writes`
  flaky before — now deterministic).
- `cargo fmt -p ds-daemon -- --check`: clean. `cargo clippy -p ds-daemon --all-targets`: no
  diagnostics in `preview.rs` (pre-existing errors in untouched files remain untouched).
- `node --check clients/preview-web/app.js`: OK.
- `python3 clients/preview-web/tests/e2e_vdev.py --vdev-only` against the **private** vdev
  (port 38801, post-fix daemon + new app.js): **overall_ok = true, 15/15 steps, all checks ok,
  0 flicker events, 2146 frame responses** (≈3× the 140 ms rate), vdev slots restored to
  reference. (Run with `DS129_VDEV_SOCK/PORT/TOKEN` + `DS129_SHOTS` pointed at the private
  instance so the concurrently-used shared demo was not disturbed.)
- `python3 tests/conformance/preview/run.py`: **7/7 OK**.

## 8. Residual notes

1. On the repo build, state image pushes go to the device via direct chunked sends
   (`device.rs handle_push`), so the preview serves state images through the
   `frame_from_state` fallback (now cached); `FrameService::last_frame` is only populated by
   pre-encoded pushes. The deployed live daemon additionally pushes images through the frame
   service (live `stream stats dial`: sent=1). Both paths are covered by the measurements.
2. The preview fallback only handles `kind:"file"` visuals; a `kind:"color"`/`"colors"` panel
   image yields `sha256=null` on the repo build (pre-existing behavior, out of scope here).
3. The shared vdev demo was left with `/controls/panel/image` = `examples/key.png`
   (restored; preview sha `ced50065…` == device frame sha) and a harmless
   `/controls/knobs/0/led` value from the LED probe. The private vdev instance under
   `/tmp/ds141/demo` was stopped after the measurements.
4. Live was read-only apart from the single authorized LED set (restored). The live daemon
   still runs the deployed (pre-fix) binary — the live "after" numbers are the private-vdev
   post-fix measurements with a same-size panel image, since the live daemon must not be
   restarted.

## 9. Evidence files

- `clients/preview-web/tests/ds141_fps.py` — the repeatable harness (poll + latency modes).
- Raw JSON dumps of every run were kept under `/tmp/ds141/*.json` during the session
  (`a1..a4`, `b/b2`, `c1..c3`, `d1..d3`, `e2e-ds141.json`); the numbers are tabulated above.
- `docs/discovery/salon-001/verification-ds141.md` — this document.
