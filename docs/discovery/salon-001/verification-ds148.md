# DS-148 verification — preview webapp: width-filling deck map, loader overlay, load marks, flash-free renders, dial frame placement

Date: 2026-11-29. Verifier: Mistral Vibe (deckstack repo, branch main). Ticket:
`docs/tickets/2026-11-29-preview-layout-loader.md` (+ owner follow-up: flash-free
deck renders, immediate paint on visibilitychange, dial frame off-module at rotation).
Scope: `clients/preview-web/{index.html,style.css,app.js}` only (?v=10 / ?v=28),
evidence under `docs/discovery/salon-001/ds148-*`, this document. The live deck
was only ever opened read-only via `ds-preview-link` (port read at run time); the
webapp never sends a mutating op.

## 1. Layout (task 1) — measured on the live URL at 1280×800 and 1920×1080

| metric | before 1280 | after 1280 | before 1920 | after 1920 |
|---|---|---|---|---|
| `.deck-wrap` box | 1248×1141 @ x16 | 1256×925 @ x12 | 1888×1690 @ x16 | 1896×1358 @ x12 |
| `#deck` svg box | 1218×1045 | 1230×832 | 1858×1594 | 1870×1266 |
| svg viewBox | `0 0 1464 1256` (fixed) | `360 360 792 536` (cropped) | `0 0 1464 1256` | `360 360 792 536` |
| slab width on screen | 513 px of 1218 (**42%**) | 957 px of 1230 (**78%**) | 781 px of 1858 (**42%**) | 1454 px of 1870 (**78%**) |
| body scroll height | 1478 | 1232 | 2118 | 1745 |
| main grid | 3 cols, 3rd col empty beside inspector | 2 cols: controls + inspector share row 2 | same as before | same |

Root cause of the whitespace: the deck SVG's fixed 4-cell margin on every side
(viewBox `0 0 1464 1256`, slab only 616 units wide = 42%). Fix: `renderDeck` now
crops the viewBox to the actually drawn content (slab + module bodies + off-deck
strip) on every render; module coordinates (OX=424, U=104) are unchanged, so the
e2e harness geometry constants still hold. Page-level tightening: 2-column main
grid (deck spans row 1 full width; controls + inspector fill row 2 — previously a
3-column grid left the third column empty), header/main/section paddings tightened
(16→12 / 12→10 / 14→12 px), `.deck-wrap` `min-width: 640px` → `min-width: 0`
(removed narrow-viewport horizontal overflow), stale inline `flex-basis:100%`
removed. Responsive stacking at ≤1100px kept. Screenshots: `ds148-before-1280/1920`,
`ds148-after-1280/1920`.

## 2. Loader overlay + staleness indicator (task 2)

- New `#deck-overlay` in the deck pane: spinner + "connecting to daemon…" until
  `preview.hello`, then "waiting for state…" until the first `preview.snapshot`,
  then a 0.45 s fade-out (`ds148-loader-connecting.png`, `ds148-loader-waiting.png`).
  While the WS is down before the first snapshot it stays up with
  "connection failed — retrying…"; with no port/token it prompts to use the panel.
- Header `#rev` now always shows `rev N · ws · last event Xs ago` (refreshed by
  every render and a 500 ms ticker; `window.__lastEventAt`), so staleness is
  visible at a glance.

## 3. Load timings (task 3) — `performance.mark` + `window.__marks` + console

app.js records `app-exec`, `matrix`, `ws-open`, `hello`, `snapshot`, `first-render`,
`first-frame` and buffered `paint:first-paint` / `paint:first-contentful-paint`
into `window.__marks` (ms since time origin) and logs
`[ds148:marks] {…}` to the console once the first frame is decoded (plus a 2.5 s
fallback log). Measured on the live loopback URL (3 runs each size, ranges):

| mark | before | after |
|---|---|---|
| first-contentful-paint | 48–52 ms | 28–83 ms (typ. 32–48) |
| placement-matrix.json fetch start | 22–38 ms | 7–9 ms (`<link rel=preload as=fetch>` + fetch moved to the top of app.js; never blocks render) |
| ws open / hello / snapshot | 54–73 / 54–74 / 56–75 ms | 27–86 / +0.7–2.6 / +0.4–1.5 ms |
| first streamed frame applied | 79–90 ms | 43–103 ms |

Nothing exceeded 1 s on the loopback path (the WS connect dominates and is
sub-100 ms), so there was no >1 s item to chase; the cheap wins taken anyway are
the matrix preload/early fetch. Example console line:
`[ds148:marks] {"app-exec":21,"matrix":25.4,"first-render":39.4,"paint:first-paint":45,"ws-open":52.6,"hello":53.3,"snapshot":53.7,"first-frame":69.7}`

## 4. Owner follow-up: flash-free renders + dial frame

- `renderDeck` is now layered and keyed: `defs` (created once), `g.base` (slab +
  grid + connector dots + labels, re-drawn only when its own signature changes),
  one `g.module` per serial inside `g.modules` (re-drawn only when that module's
  own signature — placement/connection/the control values its kind draws —
  changes), `g.dots-top`. Unchanged module groups are left completely untouched.
  Verified on vdev with a MutationObserver + element identity: 3 knob-value events
  → 3 renders, **0 module groups re-created**, all groups the same DOM elements.
  Streamed `<image>` elements are still harvested and reused on rebuild (DS-131),
  and `frameTargets` is assembled centrally for kept and rebuilt groups alike.
- `visibilitychange`: when the tab becomes visible with a render pending, the
  pending render runs immediately (verified with rAF stubbed to simulate a hidden
  tab: render stayed pending, then flushed synchronously on visibilitychange and
  the rAF was cancelled; the 120 ms fallback timer still works when visibility
  never changes).
- Dial screen frame: the `<image>` was appended to the dial group `dc`
  (`translate(100,100)`) at `(50,50)`, i.e. double-offset to the module corner —
  it hung off the module side (visible as a stray "Playback" disc next to the dial
  in `ds148-dial-frame-before.png`). Now the image sits at `(-50,-50)` in `dc`-local
  coords with the clip circle at `(0,0)`, centered on the body at any rotation
  (`ds148-dial-frame-after.png`; numerically `centered=true, insideBody=true` at
  180°). Note: on the live deck the daemon currently returns empty `dial` frames
  (`/controls/dial/image` unset there — daemon-side, pre-existing), so the live
  dial screen is dark; on vdev a pushed frame renders centered.

## 5. Test results

- `node --check clients/preview-web/app.js`: OK.
- `python3 clients/preview-web/tests/e2e_vdev.py --vdev-only` (vdev 39955, webapp
  :8080): **147/147 checks ok, exit 0** (placements still match
  `tools/placement_solver.py` at every step; off-deck strip, flicker watch,
  render counts all green). vdev reference slots restored afterwards.
- `python3 clients/preview-web/tests/ds141_fps.py poll --port 39955 … --targets
  keys,dial --seconds 15 --interval 50`: **20.02 response FPS on both targets**
  (gap mean 50.1 ms, p95 57 ms), exit 0.
- `python3 tests/conformance/run.py -k preview_web`: **10/10 OK**.

## 6. Evidence (`docs/discovery/salon-001/ds148-*`)

`ds148-before-1280.png` / `ds148-before-1920.png` / `ds148-after-1280.png` /
`ds148-after-1920.png` (live deck, read-only, before/after layout),
`ds148-loader-connecting.png` / `ds148-loader-waiting.png` (overlay states),
`ds148-dial-frame-before.png` (frame hanging off the dial) /
`ds148-dial-frame-after.png` (frame centered in the round screen at 180°),
`ds148-vdev-after.png` (vdev full page), `ds148-webcam-deck.jpg` (webcam
/dev/video1 snapshot of the physical deck).

## 7. Notes / residuals

- vdev demo state: `/controls/dial/image` was set (to `tabler:player-play`; the
  schema has no unset verb) and knob 0 value left at the last test value; slots
  restored to the reference set. The live deck was never written to.
- The live (release-build) daemon answers `frame` polls for `dial` with an empty
  payload while `/controls/dial/image` is unset — the client correctly keeps the
  screen dark (no frame ever arrived) instead of blanking a previous one.
