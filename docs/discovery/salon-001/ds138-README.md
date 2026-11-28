# DS-138 evidence — matrix coverage from slot arithmetic

Date: 2026-11-28. `tools/gen_placement_matrix.py` (stdlib) regenerates
`placement-matrix.json` (both copies: `docs/discovery/salon-001/` and
`clients/preview-web/`) from the slot arithmetic of `Slot::position()`
(`crates/ds-device/src/slot.rs`), cross-checked against `deck-map.svg` and every
existing swept matrix entry.

## Files

- `ds138-coverage.txt` — coverage stats before (git HEAD: 58 entries, 27 distinct
  slots, only swept (kind, slot) pairs) vs after (135 entries = 5 kinds × 27
  connector slots, 77 added `derived-arithmetic` entries, listed).
- `ds138-gen-report.txt` — `python3 tools/gen_placement_matrix.py --check` output:
  position() collision-free and matching slot.rs (1-4-3→78, 4-4→31, 1-4-4→79,
  2-3→22, 1-2-3→70), deck-map pins exact, every swept cell accounted for, all
  (kind, slot) pairs covered, derived entries on their arithmetic cells; the 14
  slots whose best-effort sweep rounds recorded more than one cell, resolved to the
  canonical (deck-map / camera / unanimous) cell.

## What the generator does

1. Enumerates the 28 reportable port paths observed in the SALON-001 sweeps
   (2-segment `a-b`, a∈2..4; 3-segment `1-a-b`; digits 1..=4) — the 28-slot vdev
   permutation space — and computes `position()` for each (collision-free, matching
   slot.rs). `1-4-4` (position 79) is the base MCU, not a module connector.
2. Maps each of the 27 connector slots to its flat 6×4 connector cell, pinned by
   deck-map.svg (TL (0,0), MT (3,0), TR (5,0), BL (0,3), BM (3,3), BR (5,3) and
   their per-rotation slots), the camera-verified entries (keys@2-2 → (0,0),
   rollers@1-1-4 → (0,3); DS-137 live deck: dial@1-2-3 → (0,0), knobs@4-4 → (0,3)),
   and the unanimous swept cell for the rest; the few conflicting best-effort labels
   take the documented reading (e.g. 2-4 → over-edge (6,0) per the README).
3. Preserves every swept entry (verified / verified-camera / derived) verbatim and
   adds the missing (kind, slot) pairs with confidence `derived-arithmetic`, the
   slot's arithmetic cell, and the rotation family of the same kind at the same
   connector (filtered to rotations that keep ≥ 1 cell on the 6×4 base).

## Live-deck effect (the motivating gap)

`dial@1-2-3` was connected on the live deck with no matrix entry → rendered off-deck.
After regeneration it has `{"col": 0, "row": 0, "rot": 0, "confidence":
"derived-arithmetic"}` (position 70 → top-left connector per deck-map.svg), and the
webapp places it (vertical render: (0,4) r90 — see `ds137-sidebyside.jpg`).

## Validation

- `python3 tools/gen_placement_matrix.py --check` → cross-check PASS (idempotent).
- `python3 docs/discovery/salon-001/validate_matrix.py` → PASS (extended for DS-138:
  accepts `derived-arithmetic`, requires all 5 kinds × 27 connector slots covered,
  checks derived entries against the arithmetic cells and deck-map pins).
- `python3 tools/test_placement_solver.py` → 9984 checks, 0 failures.
- `node --check clients/preview-web/app.js` → OK.
