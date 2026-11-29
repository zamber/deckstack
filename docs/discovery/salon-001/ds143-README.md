# DS-143 evidence — rotation-anchor-180 audit, fix, and live camera spot-check

Date: 2026-11-29. Ticket: `docs/tickets/2026-11-28-rotation-anchor-180.md`. Scope:
`tools/gen_placement_matrix.py`, `tools/placement_solver.py`,
`tools/test_placement_solver.py`, `docs/discovery/salon-001/validate_matrix.py`,
`docs/discovery/salon-001/placement-matrix.json`,
`clients/preview-web/placement-matrix.json`, `clients/preview-web/app.js`,
`clients/preview-web/index.html` (?v= bump). Live deck read-only (no writes, no
reseats; the webcam was only read — exposure controls were raised temporarily for
one long-exposure frame and restored afterwards).

## 1. Root cause

The matrix `rot` values came from the SALON-001 sweep labels, which the README
caveat already flags as *session-relative*, re-anchored by "ref slot = rot 0".
That anchor is wrong: the physical invariant is that the module's **corner
indicator** (fixed standard per kind at rot 0 — knobs/faders/rollers/dial = TR,
keys = TL) sits at an **outward corner of the connector cell** (the connector
cell is the module's outward corner; the connector plug is at the diagonally
opposite, center-nearest corner). Concretely, `rot` is valid iff
`rot_corner(I0[kind], rot)` is an outward corner of the entry's cell
(`outward_corners` / `invariant_rots` in `tools/gen_placement_matrix.py`):
grid-corner cells admit the two corners of the cell's horizontal deck edge;
ambiguous (edge-middle/interior) cells admit any corner that keeps >= 1
footprint cell on the base.

Live repro (ticket): knobs at slot `4-4` (bottom-left connector, base horizontal)
rendered the knob triangle 180° off — the webapp's square-module bias picked
rot 0 while the physical seating is rot 180, so the fix is `knobs@4-4: 90 -> 180`.

## 2. Audit result (all 135 entries)

`python3 tools/gen_placement_matrix.py --check` prints one `AUDIT` line per
violating entry of the on-disk matrix; the full table is `ds143-audit.txt`.

- **40 of 135 entries violated the invariant** (51 rotations re-anchored in
  total, counting entries whose `rotations` list was intersected).
- Pattern: violations concentrate on the **bottom-row connector cells**
  `(0,3)` and `(5,3)` (and the top-row `(0,0)`/`(5,0)` cells for the kinds whose
  indicator lands on the other horizontal edge) — i.e. every entry at a
  grid-corner cell whose session-relative rot put the indicator on the wrong
  horizontal edge. Per kind: keys 20, rollers 18, faders 19, dial 11,
  **knobs 14** — e.g. `knobs@4-4: [90] -> [180]` (the reported 180° render
  error: old render rot 0 vs physical 180), `knobs@1-2-2: [0] -> [180]`,
  `knobs@1-1-3: [0] -> [180]`, `knobs@1-3-4: [90] -> [180]`.
- Camera-consistent entries were preserved: `keys@1-3-2` (5,0) rot 0,
  `keys@2-2` (0,0) rot 0, `knobs@1-2-3` (0,0) rot 0, `knobs@1-4-3` (5,0) rot 90,
  `dial@1-2-3` (0,0) rot 0 — all satisfy the invariant and were not changed.

## 3. Fix

- `tools/gen_placement_matrix.py`: `rederive_rotations()` re-derives every
  entry's rotation from the physical invariant (keep listed rotations that
  satisfy it, otherwise re-set to the invariant rotation); the invariant audit
  is part of `cross_check`, so `gen --check` now fails on any violation.
  Both matrix copies regenerated in sync.
- `docs/discovery/salon-001/validate_matrix.py`: checks 3/4 no longer pin the
  session-relative "ref = rot 0" / CSV-label agreement (that was the anchor
  error); new check 6 audits all 135 entries against the DS-143 invariant
  (135/135 PASS).
- `tools/placement_solver.py` + `clients/preview-web/app.js`:
  - `top_left_from_connector` / `topLeftOf`: corner-vs-edge classification is now
    by the grid **perimeter** (a cell is a corner cell only at a grid corner),
    fixing the old center-comparison bug that treated the middle-top (3,0) and
    middle-bottom (3,3) connectors as TR/BR corners; edge-middle cells now place
    the **indicator corner** at the connector cell when that keeps the footprint
    on the base (this is what puts `rollers@4-2` on the bottom row extending
    right from (3,3), as the camera shows, instead of overlapping the knobs).
  - square 2×2 modules (knobs/dial) still expand all four in-place rotations,
    but the **matrix-listed rotation is now preferred** (`pref` in the bias),
    so the render follows the physical anchor: `knobs@4-4` renders at rot 180.
- `clients/preview-web/index.html`: `?v=` bumped (app.js 26→27, style.css 8→9)
  so browsers pick up the new app/matrix.

## 4. Camera spot-check, live config (base horizontal, rev ~945971)

Connected: `keys@1-3-2`, `dial@1-2-3`, `knobs@4-4`, `rollers@4-2`.
Fresh frame: `ffmpeg -f v4l2 -input_format mjpeg -i /dev/video1 -frames:v 1`
→ `ds143-cam-live-raw.jpg`. Note: the camera has been moved to the deck's side
since DS-139, so the raw frame is the facing view rotated 90° in-plane;
`ds143-cam-live-facing-annotated.jpg` is the frame rotated back to the facing
view with the 6×4 grid and the deduced module boxes overlaid.

Cell-by-cell (facing view) vs the webapp render after the fix
(`ds143-webapp-live-after.png`; before: `ds143-webapp-live-before.png`;
side-by-side: `ds143-sidebyside.jpg`):

| module@slot | camera (facing view) | webapp after | verdict |
|---|---|---|---|
| keys@1-3-2 | cols 2–5, rows 0–2 (top-right), landscape 5×3 keys, COOLER MASTER logo at module bottom | (2,0) rot 0 | MATCH (cell + rotation) |
| dial@1-2-3 | cols 0–1, rows 0–1 (top-left), round dial | (0,0) rot 0 | MATCH |
| knobs@4-4 | cols 0–1, rows 2–3 (bottom-left), green LED ring(s), knob triangle apex down (one knob top, two bottom — cf. `verify-live-ds125-cam-raw.jpg`) | (0,2) rot **180** | MATCH after fix (before: rot 0 → triangle 180° off, the reported bug) |
| rollers@4-2 | bottom row, strip cols 3–5 extending right from (3,3), ribbed wheels | (3,3) rot 90, cells (3,3)–(6,3) | MATCH after fix (before: "no fit"/off-deck because the old edge-corner bug placed it at (0,3)–(3,3) over the knobs) |

Rotation-by-rotation: the physical knob triangle at `4-4` (one knob at top,
two at bottom in the facing view, same arrangement as the DS-125 capture of
`knobs@1-4-3`) is exactly the webapp's rot-180 content; the pre-fix render drew
the rot-0 content (two top, one bottom) — 180° off, as reported.

Position errors: no connector-cell errors were found for the live config — the
camera confirms the matrix cells (0,0)/(5,0)/(0,3)/(3,3). The visible position
defect was `rollers@4-2` being unplaceable (rendered in the "not on deck" strip
overlapping the knobs) due to the edge-corner classification bug above; fixed.
(The "keys screen drawn right-bottom over other modules" report could not be
reproduced on the current live state — keys@1-3-2 renders at the camera-confirmed
top-right (2,0)–(5,2) with no overlap; the same solver path now also places the
rollers, so no module is drawn over another.)

## 5. Test results

```
python3 tools/gen_placement_matrix.py --check   -> cross-check PASS (135 entries, DS-143 invariant 135/135; AUDIT of pre-fix matrix listed in ds143-audit.txt)
python3 docs/discovery/salon-001/validate_matrix.py -> PASS (DS-143: 135/135 entries satisfy the corner-indicator outward-corner invariant)
python3 tools/test_placement_solver.py           -> 9991 checks, 0 failures (ALL PASSED), incl. new DS-143 assertions: knobs@4-4 -> (0,2,rot180); live config keys/dial/knobs/rollers all placed, no overlaps
node --check clients/preview-web/app.js          -> OK
webapp live (http://127.0.0.1:8080/?port=37825, rev 945968): DOM = keys (2,0,r0), dial (0,0,r0), knobs (0,2,r180), rollers (3,3,r90); "not on deck" strip empty of connected modules
```

## 6. Files

- `ds143-audit.txt` — full invariant-audit table (40 violations) + the applied fix per entry
- `ds143-cam-live-raw.jpg` — fresh `/dev/video1` frame (raw, as the ticket command produces)
- `ds143-cam-live-facing-annotated.jpg` — frame rotated back to the facing view, 6×4 grid + module boxes overlaid
- `ds143-webapp-live-before.png` / `ds143-webapp-live-after.png` — webapp DOM render before/after (knobs 0°→180°, rollers off-deck→(3,3) r90)
- `ds143-sidebyside.jpg` — annotated camera facing view vs webapp render after the fix
