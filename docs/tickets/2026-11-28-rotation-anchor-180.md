# Ticket DS-143 — module rotation rendered 180° off vs hardware (knobs), plus current-config placement audit

**Status: implemented** (2026-11-28, 2b8a5b6): matrix rotations re-anchored to the physical corner-indicator invariant; edge-connector placement fixed; camera evidence `docs/discovery/salon-001/ds143-*`.

Date: 2026-11-29. Type: data + solver fix. Live repro: knobs at slot 4-4, base
horizontal; webapp AND salon-deck show the knob triangle 180° off from the physical
module (user rotated the module physically and the render then matched — that reseat
changed the slot, per DS-112 each rotation is a different slot).

## Task

1. Root-cause the rotation anchor error: the matrix `rot` values came from
   session-relative sweep labels (README caveat). Re-derive rotation for every entry
   from the PHYSICAL rule instead: the corner indicator position (fixed standard per
   kind — knobs/faders/rollers/dial TR, keys TL at rot 0) diagonally opposite the
   connector cell, plus the outward-corner rule in topLeftOf. I.e. rot must satisfy:
   indicator_corner(rot) == opposite(outward corner at the connector cell). Audit ALL
   135 matrix entries against this invariant; fix the ones that violate it (knobs are
   off by 180). Camera spot-check with the live deck (webcam /dev/video1, base
   horizontal now, knobs@4-4 + dial@1-2-3 + keys@1-3-2 + rollers@4-2 connected).
2. Also audit the current live config's POSITIONS (user: webapp draws the keys video
   "translated to right-bottom, sitting on other modules"): render the live config in
   the webapp, compare with a fresh camera frame cell-by-cell, fix any connector-cell
   errors in the matrix (same generator: tools/gen_placement_matrix.py).
3. Keep tools/test_placement_solver.py + validate_matrix.py + gen --check green;
   sync clients/preview-web/placement-matrix.json; bump webapp ?v=. Evidence under
   docs/discovery/salon-001/ (prefix ds143-): camera frame + webapp screenshot + the
   invariant-audit table.
4. Report: how many entries were wrong, the pattern (e.g. all knobs +180), the fix.

## Links
DS-122, DS-137, DS-138, DS-124, SALON-001 (corner indicator cross-position rule),
SALON-003.
