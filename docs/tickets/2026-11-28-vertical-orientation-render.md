# Ticket DS-137 — vertical base renders wrong in the preview webapp

Date: 2026-11-28. Type: bugfix (solver vertical mapping + webapp render). Live repro:

**Status: implemented** (2026-11-28, DS-137): camera-verified vertical mapping `(col,row)->(row,5-col)`, `rot+90` in `tools/placement_solver.py` (`map_cell`/`map_rot`) and `clients/preview-web/app.js` (`mapCell`/`mapRot`); tests assert the camera anchors; evidence `docs/discovery/salon-001/ds137-*` (side-by-side, captures, README).
base is tilted VERTICAL right now; the webapp shows 4x6 but module placement/orientation
looks wrong (e.g. dial/knobs at the bottom where they should not be).

## Task

1. Determine the CORRECT vertical mapping. SALON-001 finding 1: vertical transposes the
   logical grid 6x4 -> 4x6. The current solver does (col,row) -> (row,col) and keeps rot.
   Verify against the PHYSICAL deck with the webcam (/dev/video1, raw frame is the facing
   view; the base is vertical NOW — capture and compare which cells modules occupy).
   Consider that the transpose may need a flip ((col,row)->(row, cols-1-col) etc.) and
   that rot may need +/-90 under tilt. Pick the mapping that matches the camera.
2. Fix tools/placement_solver.py (vertical arm) + the JS port in
   clients/preview-web/app.js so both agree; update tests (vertical arm must assert the
   camera-verified mapping, not just self-consistency).
3. Evidence: camera capture in vertical + webapp screenshot side-by-side under
   docs/discovery/salon-001/ (prefix ds137-). Report the chosen mapping with justification.

## Links
DS-122, DS-123, DS-124, DS-125, SALON-003, docs/contracts/placement.md.
