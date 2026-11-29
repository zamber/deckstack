# DS-146 evidence — rotation reporting vs reality + consumer-side per-module rotation (2026-11-29)

Ticket: `docs/tickets/2026-11-29-rotation-reporting-consumer.md`. Live deck (read-only
watch; the owner was physically rotating modules during the session): base
`MHBS01AA461251603330` horizontal, keys `MHKD15AA431251602831`@1-3-2,
dial `MHDD01AA221252301435`@1-2-3, knobs@4-4, rollers@4-2 (live `/devices` on the
release daemon, port 39995, rev ~1014245 / 1034089).

## 1. ROLLERS OFF-BASE — camera says fully on the bottom row (task 1)

Fresh `/dev/video1` frames match the DS-143 raw capture (`ds143-cam-live-raw.jpg`)
frame-for-frame in layout, so the physical seating is unchanged since DS-143.

- `ds146-cam-live-raw.jpg` / `ds146-cam-live-bright.jpg` — fresh raw webcam frames.
- `ds146-cam-live-facing-annotated.png` — the raw frame rotated to the facing view
  with the 6x4 grid fitted by homography on the 15 detected key centres (keys are
  camera-verified at cols 2-5, rows 0-2; the fit residuals are < 0.03 cells).
  Red box = the old render placement (3,3)-(7,3) (col 6 off-base); green box = the
  corrected (2,3)-(5,3). The physical rollers module (ribbed strip, bottom row)
  starts at the col-2 boundary — its left end cap is aligned with the keys
  module's left edge — and is 4 cells long, ending at the base's right edge:
  cells (2,3)-(5,3), FULLY ON the bottom row. The DS-143 sidebyside crop
  (`ds143-sidebyside.jpg`, zoomed in this session) shows the same: the module's
  left end sits at the knobs' right edge, not one cell further right.
- Fix: `placement-matrix.json` (both copies) `rollers@4-2` corrected from
  connector cell (3,3) rot 90 "derived" to **(2,3) rot 90 "verified-camera"**
  (the rollers sweep's "rot90cw, bottom-left" reading + this camera evidence);
  `tools/gen_placement_matrix.py` documents that a kind may override the
  slot-canonical cell from the camera and `build_matrix` preserves it.
  `gen_placement_matrix.py --check` PASS, `validate_matrix.py` PASS (135/135
  invariant), solver tests 9992 checks 0 failures (test (e) now asserts
  rollers@4-2 at (2,3,90) with every cell on the 6-wide base).
- `ds146-webapp-live-before.png` — live webapp render BEFORE the fix: rollers@4-2
  drawn at cells (3,3)-(6,3), the col-6 cell hanging off the slab into the margin
  (DOM: `rollers · slot 4-2 · 90° translate(736,736)` = col 3, row 3).
- `ds146-webapp-live-after.png` — live webapp render AFTER the fix: rollers at
  cells (2,3)-(5,3) (DOM `translate(632,736)` = col 2, row 3), right end flush
  with the slab edge — matches the camera.
- `ds146-sidebyside.jpg` — camera facing view (annotated) | webapp after.

## 2. ROTATION AUDIT of the live slots vs the camera (task 2)

`ds146-audit.txt` — per-slot table: matrix rot, camera observation, render.

| slot | matrix (after DS-143) | camera | verdict |
|---|---|---|---|
| keys@1-3-2 | (5,0) rot 0 | keys at cols 2-5 rows 0-2, COOLER MASTER logo at the bottom edge reading upright in the facing view | rot 0 ✓ (a rot-180 module would put the logo at the top, upside down) |
| dial@1-2-3 | (0,0) rot 0 | dial module at cols 0-1 rows 0-1 (top-left, round) | rot 0 ✓ (DS-137 vertical camera anchor also holds: facing (0,0) -> render (0,5)) |
| knobs@4-4 | (0,3) rot 180 | green LED ring pair sits at the BOTTOM of the knobs module (cols 0-1, rows 2-3) — at rot 0 the pair would be at the top | rot 180 ✓ (DS-143 fix, re-confirmed) |
| rollers@4-2 | (2,3) rot 90 (DS-146 fix) | horizontal 4x1 strip on the bottom row, left end at col 2 | ✓ (task 1) |

No other matrix rot disagreed with the camera; the only wrong entry was the
rollers@4-2 connector CELL (task 1). The vertical mapping composing with module
rot (DS-137) was verified in the render (`map_cell`/`map_rot` = (row,5-col) +
rot+90) and is now ported to salon-deck's `deck_placement.py` (it still used the
pre-DS-137 plain transpose and lacked the DS-143 pref tie-break, so its live
state showed dial@1-2-3 "no matrix entry" and rollers@4-2 "connector taken /
no fit" from a stale 58-entry matrix copy).

## 3. PREVIEW knob LED ring segments rotate with the module rot (task 3)

`clients/preview-web/app.js` knobs branch: the LED ring is now drawn as a
SEGMENTED ring (24 segments, `stroke-dasharray`) plus a value arc from the
min-stop (-120°) to the knob pointer and a min-stop index dot — all inside the
module-local `inner` group, which is rotated by the module's rot about the
module centre, so the segment positions rotate with the module in ANY
orientation. Verified on the vdev daemon (ds-vdevctl moves, restored after):

- `ds146-vdev-dial180-knobs90.png` — knobs@1-2-4 at rot 90: the two lit knobs sit
  on the left (rotated layout), segmented rings + value arcs rotated with them
  (DOM: `inner` transform `rotate(-90)`, ring `stroke-dasharray="4.79 2.93"`);
  dial@4-4 at rot 180: the streamed dial frame stays CENTERED on the dial body
  (image at (-50,-50) in the dial group's local frame, clip circle at 0,0 — the
  DS-148 fix, re-verified at rot 180: content rotates with the module, frame
  centered). `node --check` OK.
- `ds146-vdev-vertical-knobs180.png` — vdev base vertical: knobs@1-2-4 mapped
  rot 90+90=180, `inner` `rotate(-180)` — segments rotate in the 4x6 render too.

## 4. SALON-DECK consumer rotation (task 4)

salon-deck branch `salon-002-ds112-port`, commit 199982a (deployed to the pinned
worktree `/var/home/catwars/repos/salon-deck-ports/salon-002-ds112-port`,
`salon-deck.service` restarted only; evidence bundle in the salon-deck repo under
`docs/evidence/ds-146/`):

- `deck_placement.py` — webapp solver ported line-by-line: `map_cell`/`map_rot`
  (DS-137), perimeter `top_left_of` with the DS-143 indicator rule, `pref`
  tie-break. Live `/state.json` (127.0.0.1:8766) after deploy now matches the
  webapp and the camera: keys (2,0) rot 0, dial (0,0) rot 0, knobs (0,2) rot 180,
  rollers (2,3) 4x1 rot 90 connector (2,3) — previously dial was "no matrix
  entry" and rollers "connector taken / no fit".
- `salon_deck.py` — `_screen_degrees(kind)`: dial screen frames (show_mode /
  show_badge) rotate by the DIAL module's placement rot (+ base tilt), the panel
  (repaint) by the KEYS module's rot; vertical composes via the DS-137 +90.
  Tests with fakes: 209 OK (4 new), incl. repaint/dial-push `rotate=` kwargs.

## Files

- `ds146-cam-live-raw.jpg`, `ds146-cam-live-bright.jpg`, `ds146-cam-live-raw-after-deploy.jpg` — fresh webcam frames (before/after the salon-deck deploy; layout unchanged, read-only watch)
- `ds146-cam-live-facing-annotated.png` — facing view + homography-fitted 6x4 grid + old/new rollers boxes
- `ds146-webapp-live-before.png` / `ds146-webapp-live-after.png` — live webapp render before/after the matrix fix
- `ds146-sidebyside.jpg` — camera | webapp-after
- `ds146-vdev-dial180-knobs90.png`, `ds146-vdev-vertical-knobs180.png` — rotated-module vdev renders (knob LED ring segments + centered dial frame)
- `ds146-audit.txt` — the rotation audit table + commands
