# DS-131 + DS-132 verification — preview-web reactivity / frame-flash fix + styling round 2

Date: 2026-11-28 (session ~20:20–21:10 CET). Verifier: Mistral Vibe (deckstack repo).
Scope: `clients/preview-web/` (app.js, style.css, index.html, tests/ds131_perf.py),
evidence captures under `docs/discovery/salon-001/` (`ds131-*`, `ds132-*`), this
document. Tickets: DS-131 (`docs/tickets/2026-11-28-preview-reactivity-frameflash.md`),
DS-132 (`docs/tickets/2026-11-28-preview-styling-round2.md`). The live deck was only
read (page + `GET /preview/api/state`); the vdev demo was driven with `ds-vdevctl`
moves/injects and restored to its reference slots afterwards.

## 1. Environment and method

- Webapp served by `serve.py` at `http://127.0.0.1:8080/` (no-store), opened as
  `?token=…&port=…` in headless chromium (python-playwright, `--no-sandbox`,
  chromium-1217 auto-detected like `e2e_vdev.py` does).
- vdev demo: socket `/tmp/ds121-demo/vdev.sock`, preview port **39955**, token
  `dace7377…a7fa6`. Scripted `ds-vdevctl move` reseats (`/devices` events) and
  `inject` control events (`/deck/control/...` topics) via single-event ndjson files.
- Live deck (read-only): URL from `ds-preview-link` at run time (port was **39617**
  during these runs — never hardcoded), token `a3d87b28…e7769`. The owner was
  physically reconfiguring the deck: all modules except the base were
  `disconnected` for the whole session, base `vertical`. No writes were made.
- New harness `clients/preview-web/tests/ds131_perf.py` (committed): init script wraps
  WebSocket (timestamps every ws event), runs a MutationObserver on
  `#deck`/`#controls`/`#inspector-body` (childList + href attribute changes), a rAF
  ticker, and a **50 ms DOM sampler** that records any `image.frameshot` whose href is
  empty after having been set once per kind (`__blanks`) plus any href removal
  (`__hrefClear`). app.js itself stamps every render with the ws event times batched
  into it (`window.__latLog` = {evs, dom, paint}); paint = the rAF frame that carries
  the mutations (for rAF-batched renders) or the next rAF (for synchronous renders).
  Per event: event→DOM and event→paint latencies; p50/p95/max reported.
- "Before" numbers were measured with the HEAD version of app.js temporarily restored
  (`git show HEAD:…`), same harness, so before/after are apples-to-apples.
- Re-run: `python3 clients/preview-web/tests/ds131_perf.py --tag <name> [--vdev-only|--live-only] --out /tmp/x.json`
  (env overrides `DS131_*`, live URL from `ds-preview-link`).

## 2. DS-131 results — event→paint latency (target: p95 < 50 ms)

| run | phase | events | event→DOM p50/p95/max (ms) | event→paint p50/p95/max (ms) |
|---|---|---|---|---|
| vdev BEFORE (HEAD app.js) | scripted (injects+moves) | 27 | 60.6 / 61.0 / 61.0 | 63.4 / 72.5 / 72.6 |
| vdev BEFORE | 20 s stream | 7 | 2.4 / 60.6 / 60.6 | 9.9 / 71.8 / 71.8 |
| vdev AFTER (DS-131) | scripted | 25 | 1.3 / 8.4 / 8.5 | 4.8 / 14.8 / 15.3 |
| vdev AFTER | 20 s stream | 9 | 8.0 / 8.2 / 8.2 | 8.2 / 9.6 / 9.6 |
| vdev FINAL (DS-131+132 code) | scripted | 25 | — | 8.5 / 13.7 / 16.4 |
| vdev FINAL | 20 s stream | 7 | — | 6.3 / 7.6 / 7.6 |
| live BEFORE (read-only, 45 s) | passive (owner reconfiguring) | 445 | 60.4 / 308.1 / 959.0 | 67.3 / 320.3 / 971.2 |
| live AFTER | passive | 460 | 7.8 / 16.3 / 42.7 | 7.8 / 16.3 / 42.7 |
| live FINAL | passive | 429 | — | 9.6 / 16.2 / 17.2 |

**PASS: p95 = 13.7–16.2 ms after (target < 50 ms).** The before-tail on live (p99 709 ms,
max 971 ms) was the 60 ms `setTimeout` debounce queueing behind bursts of
`/controls/panel/image` events while the owner reconfigured the deck; after, the same
burst costs one render per frame and p99 = 16.7 ms.

### Frame flash (target: 0 blank samples @ 50 ms, 0 href clears)

| run | 50 ms samples | blank samples | href clears | ever-set kinds |
|---|---|---|---|---|
| vdev BEFORE | 209 + 399 | **0** | **0** | keys |
| vdev AFTER/FINAL | 209 + 399 | **0** | **0** | keys (15 sliced images, all set) |
| live BEFORE/AFTER/FINAL | 920 each | **0** | **0** | (none — no module connected on live) |

**PASS: 0 blank samples, 0 href removals on vdev and live.** Note: the vdev serves no
`dial` frame at all (DS-129 §6.1), so on the vdev the dial `<image>` never gets an href
(never "set", hence never "blank"); the no-flash guarantee for the dial is the same
code path as the keys (verified structurally + on live once the dial reconnects — see
residual issues).

### What changed for DS-131 (app.js)

1. `renderSoon()` no longer debounces on a fixed 60 ms `setTimeout`: it schedules one
   `requestAnimationFrame` (plus a 120 ms timer fallback for throttled/hidden tabs,
   whichever fires first cancels the other). All ws events arriving before the next
   frame coalesce into a single `renderAll()` inside the rAF callback, so the DOM
   mutations land in that frame's paint — event→paint ≤ 1 frame + render time.
2. `renderAll()` cancels a pending scheduled render (a `/devices` event that renders
   synchronously makes a pending rAF render redundant) and records the DS-131 latency
   probe (`window.__latLog`, inert unless the harness arms it).
3. Avoidable render work removed via input signatures: `renderDeck()` rebuilds only
   when the device set / orientation / drawn control values / matrix changed;
   `renderControls()` only when the control list or selection changed;
   `renderInspector()` only when the selection, its value, or bindings changed. An
   event that affects none of them (e.g. `/controls/panel/image` bursts) now costs no
   DOM work at all instead of rebuilding three SVGs.
4. Frame flash killed structurally: (a) new frames are decoded off-DOM (`new Image()`)
   and only swapped onto the visible `<image>` after `onload` — the old href stays
   until the new frame is ready, never cleared, never set mid-decode; (b) `renderDeck()`
   harvests the existing `image.frameshot` elements per serial and re-attaches them to
   the rebuilt modules, so a re-render never re-creates (and never re-decodes/blanks)
   a screen; (c) a freshly created `<image>` gets the cached href *before* being
   appended, and `applyCachedFrames()` still runs in the same synchronous pass at the
   end of `renderDeck()` (before any paint).

Regression: `tests/e2e_vdev.py --vdev-only` re-run after the changes — **14/14 PASS**
(including no-flicker rAF sampler, dom==solver, replug, restore; one run flaked on
`replug-transient-seen` because the harness's own state poll missed the transient —
`saw_disconnected_in_state` was false too — re-run passed). `node --check app.js` OK.

## 3. DS-132 results — styling round 2 (vanilla SVG, no deps)

Ported from the hubdeck reference (`hubdeck-upstream app/src/components/DeckView.tsx`
+ `deck.css`) into `renderDeck()`/`drawModule()` + `style.css`; `?v=` assets bumped
(`app.js?v=24`, `style.css?v=7`):

- **keys**: recessed matte panel + blank plate + **15 glass keys** (5×3, hubdeck
  KW/KH/KGX/KGY geometry); each key window shows its own 72×72 slice of the streamed
  480×272 panel frame via a nested-`<svg viewBox>` slice (window origins from
  `crates/ds-daemon/src/frames/encode.rs` `KEY_WINDOW_X/Y`), plus cap shadow, side,
  rim, top highlight, vignette + dome gloss.
- **dial**: raised pad, knurled turning cylinder (dashed knurl ring + notch rotated by
  the dial value), thick glossy **bezel** (`ds-bezel` radial), round screen with the
  streamed 240×240 frame clipped to a circle (`ds-dclip`), glass dome over it.
- **knobs**: recessed face with the Y ridge, three wells with LED rings (halo when
  lit), knurled cylinders with brushed caps + pointer tick.
- **faders**: recessed **tray**, five slots, LED glow in the slot below the cap, caps
  with stacked drop shadows + ribbed front (clipped diagonal ribs) + top highlight.
- **rollers**: trough along the long axis with **end caps** at both ends, ribbed
  coupling in the middle, two ribbed wheels.
- **slab**: drop shadow (blur filter, static layer only), rim highlight, fine grid,
  and **connector dots** at every matrix-mapped cell (perimeter), drawn from
  `placement-matrix.json` (transposed when the base is vertical, like
  `deck-map.svg`); the dot at a placed module's connector cell is drawn on top in
  accent violet.
- module bodies: gloss overlay + light-grey accent stripe on one short side
  (hubdeck `ModuleBody`); new gradients `ds-gloss/dome/vign/knurl/accent/capside/
  matte/bezel/cap/scr`.

Evidence: `ds132-vdev-a-*` (keys+dial+knobs+rollers placed), `ds132-vdev-b-*`
(+rollers), `ds132-vdev-restored-*` (reference slots), `ds132-vdev-mod-<kind>.png`
close-ups, `ds132-live-*` (read-only live, vertical slab with connector dots and the
off-deck strip for the disconnected modules), and **`ds132-side-by-side-hubdeck.png`**
— side-by-side vs `hubdeck-upstream/docs/images/hubdeck-main.png` (same module
arrangement: rollers TL, knobs TR, keys BL, dial BR).

## 4. Residual issues / notes

1. **vdev serves no `dial` frame** (pre-existing, DS-129 §6.1): on the vdev the dial
   screen stays dark (its `<image>` is created empty and never set — by design it is
   never cleared, and once a frame exists it is only ever replaced with a decoded
   one). The dial no-flash path is identical code to the keys (element reuse +
   decode-then-swap); on live it could not be exercised this session because the dial
   module was disconnected the whole time (owner reconfiguring). Re-check on live once
   the dial is re-attached.
2. **cmd→DOM for `ds-vdevctl move` is still daemon-bound** (~0.9–2 s, the 1 s rescan
   tick) — not the webapp; ws-event→paint is now ≤ ~17 ms (see §2).
3. On live, all non-base modules were `disconnected` during verification, so the live
   pass exercised the latency path (429–460 real ws events, incl. panel-image/LED
   bursts) and the 50 ms blank sampler, but no live screens were on. The live
   screenshots show the vertical 4×6 slab with connector dots + off-deck strip.
4. One `e2e_vdev.py` run flaked on `replug-transient-seen` (harness state-poll missed
   the transient; `saw_disconnected_in_state=false` in the same run); two other runs
   (before and after the styling change) were 14/14 PASS.
5. The streamed keys frame is sliced per key into 15 `<image>` elements sharing one
   data URL (one decode, 15 draws) — frame apply cost stays ~1 frame (measured: frame
   responses 140 ms apart, 0 blank samples).

## 5. Evidence files (all under `docs/discovery/salon-001/`)

- `ds131-before*/ds131-before2*` — before captures (HEAD app.js), `ds131-after*`,
  `ds131-final*` — after captures (vdev full page/module close-ups/stream/restored,
  live open), plus JSON dumps of the numbers (harness `--out`).
- `ds132-vdev-a-*`, `ds132-vdev-b-*`, `ds132-vdev-restored-*`, `ds132-vdev-*`,
  `ds132-live-*`, `ds132-side-by-side-hubdeck.png`.
- `clients/preview-web/tests/ds131_perf.py` — the repeatable perf/flicker harness.
