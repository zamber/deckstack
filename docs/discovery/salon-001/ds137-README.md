# DS-137 evidence — vertical-orientation render vs the physical deck (camera oracle)

Date: 2026-11-28. Live deck (real `hid:` daemon, port 37825, rev 813516 at capture):
base `MHBS01AA461251603330` **vertical** (`orientation: "vertical"`), connected modules
`dial@1-2-3` (position 70) and `knobs@4-4` (position 31); keys@2-2 and rollers@1-1-4
disconnected (the owner was actively reseating — they are physically resting on the
deck in the captures but not connected). Read-only: no daemon writes, no restarts,
no reseats; the webcam was only read.

## Files

- `ds137-cam-raw.jpg`, `ds137-cam-raw2.jpg` — `/dev/video1` raw frames (facing view)
  at the start/end of the session. The raw frame is the facing view: the fixed
  background (shelf at top) template-matches the flat-era capture
  `verify-live-ds125-cam-raw.jpg` at rotation 0 (NCC +0.65 vs −0.64 at 180), so the
  camera is upright and unmoved between the flat and vertical sessions.
- `ds137-webapp-live-raw.png` — webapp (before the fix): 4×6 render, only knobs placed
  at (2,0) r90 (old plain-transpose mapping), `dial@1-2-3` off-deck ("no matrix entry").
- `ds137-webapp-live-fixed.png`, `ds137-webapp-deck-fixed.png` — webapp after the fix:
  dial@1-2-3 at (0,4) r90, knobs@4-4 at (2,4) r90 (matches `placement_solver.py`
  exactly: dial (0,4) r90, knobs (2,4) r90 on the 4×6 grid).
- `ds137-sidebyside.jpg` — A: camera facing view (dial top-left (0,0)–(1,1), knobs
  bottom-left (0,2)–(1,3)); B: webapp render as drawn (portrait 4×6); C: render
  rotated 90° CW = the facing view — dial top-left, knobs bottom-left, matching A.

## Camera findings (what the vertical deck physically looks like)

- The vertical base presents **6 cols × 4 rows landscape** in the facing view (module
  assembly ≈ 680×475 px with square ≈113 px cells; 6×4 fits, 4×6 does not), upstream
  cable still exiting the top edge — the facing view keeps the flat grid's cell layout:
  the connected `dial@1-2-3` (flat connector cell (0,0), top-left) sits at facing-view
  top-left (0,0), and `knobs@4-4` (flat cell (0,3), bottom-left) sits at facing-view
  bottom-left (0,3). I.e. in the facing view the mapping is the identity; the 4×6
  logical grid the webapp draws is the facing view rotated 90°.
- The webapp renders the logical grid as a 4×6 portrait (contract §3), so the
  camera-correct mapping from flat matrix cells to the vertical render is the facing
  view rotated 90° **CCW**: `(col,row) → (row, FLAT_COLS−1−col)` = `(row, 5−col)`, and
  because the render is the facing view rotated CCW, module content appears rotated by
  an extra +90° CCW: `rot → (rot+90) % 360`.

## Chosen mapping (implemented in tools/placement_solver.py + clients/preview-web/app.js)

- cell: `(col,row) → (row, 5−col)` on the 4×6 grid (was `(row,col)`)
- rot: `(rot+90) % 360` (was: keep rot)
- grid dims unchanged: vertical = 4 cols × 6 rows (SALON-001 finding 1)

Camera anchors asserted in `tools/test_placement_solver.py` (b): `map_cell(0,0)→(0,5)`
(dial@1-2-3, camera facing top-left), `map_cell(0,3)→(3,5)` (knobs@4-4, camera facing
bottom-left), `map_cell(5,3)→(3,0)`, `map_rot(0)→90`; the vertical candidate set is the
image of the horizontal one under this mapping, and the live-deck modules place at the
camera-mapped cells.

## Justification

The old arm `(col,row)→(row,col)` + keep-rot put `knobs@4-4` at render connector (3,0)
(top-right) while the camera shows it at facing bottom-left — and with the render being
the facing view rotated CCW, the correct image of facing (0,3) is (3,5), not (3,0): the
plain transpose is missing the horizontal flip that the 90° view rotation introduces.
The +90 rot shift follows from the same rotation (content appears +90° CCW in the
render). Both solvers (python + JS) now implement the identical mapping; tests assert
the camera-verified values, not just self-consistency.

## Test results

`python3 tools/test_placement_solver.py` → 9984 checks, 0 failures (ALL PASSED);
`node --check clients/preview-web/app.js` → OK;
`python3 docs/discovery/salon-001/validate_matrix.py` → PASS (135 entries, see DS-138).
