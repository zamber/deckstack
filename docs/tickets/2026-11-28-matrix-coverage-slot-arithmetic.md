# Ticket DS-138 — placement matrix coverage: deduce missing (kind, slot) entries from the slot arithmetic

Date: 2026-11-28. Type: data + solver robustness.

**Status: implemented** (2026-11-28, DS-138): `tools/gen_placement_matrix.py` derives connector cells for all 27 connector slots + base MCU from `Slot::position()`, cross-checked against deck-map.svg and every swept entry; 135 entries (77 new `derived-arithmetic`), both placement-matrix.json copies regenerated, `validate_matrix.py` extended; evidence `docs/discovery/salon-001/ds138-*`; solver tests green.

## Problem

Live deck right now has dial@1-2-3 connected — no matrix entry, so it renders off-deck
("nothing renders besides …"). The matrix covers only swept (kind, slot) pairs.

## Task

The slot encodes the connector: Slot::position() (crates/ds-device/src/slot.rs) decodes
the port path as base-4 -> connector index; deck-map.svg pins the connector cells
(TL (0,0), MT (3,0), TR (5,0), BL (0,3), BM (3,3), BR (5,3) + edge middles + over-edge).
Derive connector cell from position arithmetic for ALL 26 connectors + base MCU, cross-check
against every existing matrix entry (must agree), and emit matrix entries for every
(kind, slot) combination a module can report (all pids x all slots), with
confidence "derived-arithmetic" where not swept/camera-verified. Rotation for derived
entries: same connector, same kind => same rotation family as the swept entry for that
connector+kind (2x2 free-rotates anyway).

Deliverables: updated docs/discovery/salon-001/placement-matrix.json (validated by
validate_matrix.py — extend it to accept derived-arithmetic), a generator script
tools/gen_placement_matrix.py (stdlib) so the matrix is reproducible, sync
clients/preview-web/placement-matrix.json, solver tests still green
(tools/test_placement_solver.py), and a short note in README.md. Camera spot-check of
2-3 derived entries if the base is in a known orientation (optional, camera /dev/video1).

## Links
DS-122, DS-123, DS-124, DS-137, SALON-001.
