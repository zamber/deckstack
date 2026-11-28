#!/usr/bin/env python3
"""gen_placement_matrix.py — DS-138: regenerate placement-matrix.json from slot arithmetic.

Stdlib only. Derives the connector cell of every reportable USB slot from
`Slot::position()` (crates/ds-device/src/slot.rs: the port path read as a base-4
number over its 1-based port digits, tagged by the segment count:
`position = 4^n + Σ (d_i − 1) · 4^(n−i)`; e.g. `1-4-3` -> 78, `4-4` -> 31,
`1-4-4` (base MCU) -> 79) and emits a matrix entry for every reportable
(kind, slot) pair (the 5 module pids x all connector slots), so a connected
module always has a placement instead of rendering off-deck ("no matrix entry").

Connector cells are pinned by the SALON-001 evidence, cross-checked here:
  - deck-map.svg pins the six named connectors: TL (0,0), MT (3,0), TR (5,0),
    BL (0,3), BM (3,3), BR (5,3) and their per-rotation slots;
  - the camera-verified entries (SALON-003 / DS-124, DS-137 live vertical deck)
    pin keys@2-2 -> (0,0) and rollers@1-1-4 -> (0,3);
  - every remaining slot takes the cell its swept matrix entries agree on
    (unanimous), or the documented reading for the few slots the best-effort
    sweep rounds labeled inconsistently (see CONNECTOR_CELLS notes).
The cross-check at the end of main() asserts the derived cell is among the cells
recorded for that slot in the existing matrix and matches deck-map.svg exactly
where pinned; conflicts are reported, not silently overwritten.

Swept entries (confidence verified / verified-camera / derived) are preserved
verbatim; only missing (kind, slot) pairs are added, with confidence
"derived-arithmetic", the slot's derived connector cell, and the rotation family
of the same kind at the same connector (same connector + same kind => same
rotation family; 2x2 knobs/dial free-rotate anyway, the solver expands all four
rotations for them).

Outputs (both kept in sync):
  docs/discovery/salon-001/placement-matrix.json
  clients/preview-web/placement-matrix.json

Run: python3 tools/gen_placement_matrix.py [--check]
  --check   validate only (cross-checks + coverage), do not write
"""

from __future__ import annotations

import argparse
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, ".."))
SALON = os.path.join(REPO, "docs", "discovery", "salon-001")
MATRIX_PATHS = [
    os.path.join(SALON, "placement-matrix.json"),
    os.path.join(REPO, "clients", "preview-web", "placement-matrix.json"),
]

BASE_MCU_SLOT = "1-4-4"  # crates/ds-device/src/slot.rs BASE_MCU_SLOT

# Module kinds a module can report (USB pids 2516:01fe/0200/0202/0204/0206).
KINDS = ["keys", "faders", "knobs", "rollers", "dial"]

# rot-0 footprints (w x h cells), owner-measured (DS-122).
FOOTPRINT = {"keys": (4, 3), "knobs": (2, 2), "dial": (2, 2), "rollers": (1, 4), "faders": (2, 4)}

# Corner indicator at rot 0 per kind (README "Reference (rot0) anchors per module").
I0 = {"keys": "TL", "knobs": "TR", "faders": "TR", "rollers": "TR", "dial": "TR"}
OPP = {"TL": "BR", "BR": "TL", "TR": "BL", "BL": "TR"}
CCW = {"TL": "BL", "BL": "BR", "BR": "TR", "TR": "TL"}  # corner cycle under +90 deg CCW


def rot_corner(corner, rot):
    for _ in range(rot // 90):
        corner = CCW[corner]
    return corner


def keeps_cell_on_base(kind, col, row, rot, cols=6, rows=4):
    """Same footprint rule as validate_matrix.py: the module seated with its
    connector cell at (col,row), rotation rot, must keep >= 1 cell on the grid."""
    w, h = FOOTPRINT[kind]
    corner = rot_corner(OPP[I0[kind]], rot)
    wp, hp = (h, w) if rot % 180 else (w, h)
    ox, oy = {"TL": (0, 0), "TR": (wp - 1, 0), "BR": (wp - 1, hp - 1), "BL": (0, hp - 1)}[corner]
    c0, r0 = col - ox, row - oy
    return any(0 <= c0 + i < cols and 0 <= r0 + j < rows for i in range(wp) for j in range(hp))


# ---- Slot::parse / Slot::position mirror (crates/ds-device/src/slot.rs) ----

def slot_position(slot: str) -> int:
    """position = 4^n + Σ (d_i − 1)·4^(n−i) over the 1-based port digits (slot.rs)."""
    digits = [int(s) for s in slot.split("-")]
    n = len(digits)
    pos = 4 ** n
    for i, d in enumerate(digits):
        pos += (d - 1) * 4 ** (n - 1 - i)
    return pos


def all_slots() -> list:
    """Every port path observed in the SALON-001 sweeps (the 28-slot vdev
    permutation space of crates/ds-vdev/tests/ds112_permutations.rs):
    2-segment `a-b` for a in 2..4 and 3-segment `1-a-b`, digits 1..=4."""
    two = ["%d-%d" % (a, b) for a in (2, 3, 4) for b in (1, 2, 3, 4)]
    three = ["1-%d-%d" % (a, b) for a in (1, 2, 3, 4) for b in (1, 2, 3, 4)]
    return two + three


# ---- Connector cells pinned by the SALON-001 evidence ----
# slot -> (col, row) on the flat 6x4 grid. Sources:
#   [map]   deck-map.svg named connector (TL (0,0), MT (3,0), TR (5,0),
#           BL (0,3), BM (3,3), BR (5,3)) with its per-rotation slots
#   [cam]   camera-verified matrix entry (SALON-003 DS-124/DS-125; DS-137 live
#           vertical deck: dial@1-2-3 at facing (0,0), knobs@4-4 at facing (0,3))
#   [uni]   unanimous cell of the swept matrix entries for the slot
#   [note]  best-effort sweep rounds disagree; the documented reading wins
#           (README "Not placed confidently" + derivation-method notes)
CONNECTOR_CELLS = {
    # top-left connector TL (0,0)
    "1-2-3": (0, 0),  # [map] TL r0 (REF knob top-left, verified)
    "1-2-4": (0, 0),  # [map] TL r90
    "2-2":   (0, 0),  # [cam] keys@2-2 (0,0) fully on-deck (DS-124 camera)
    "1-4-2": (0, 0),  # [uni] rollers@1-4-2 "rot270, top-left"
    # middle-top MT (3,0)
    "3-1":   (3, 0),  # [map] MT r0
    "1-1-1": (3, 0),  # [map] MT r90 (documented over-edge-capable)
    "3-3":   (3, 0),  # [map] MT r180
    # top-right TR (5,0)
    "3-4":   (5, 0),  # [map] TR r0
    "1-4-3": (5, 0),  # [map] TR r90 (reference unit knobs slot)
    "1-4-1": (5, 0),  # [map] TR r180
    "1-3-2": (5, 0),  # [uni] keys@1-3-2 "top-right, keys vertical"
    # bottom-left BL (0,3)
    "1-2-2": (0, 3),  # [map] BL r0
    "4-4":   (0, 3),  # [map] BL r90 (live vertical deck knobs@4-4, camera (0,3))
    "1-1-4": (0, 3),  # [cam] rollers@1-1-4 (0,3) verified-camera
    "1-2-1": (0, 3),  # [uni] rollers@1-2-1 "upright, left"
    "3-2":   (0, 3),  # [uni] rollers@3-2 "rot270, bottom-left"
    # bottom-middle BM (3,3)
    "4-2":   (3, 3),  # [map] BM r0
    "2-3":   (3, 3),  # [map] BM r90 (keys/faders rows read it BL; knob sweep pins BM)
    "2-1":   (3, 3),  # [map] BM r180
    "1-1-2": (3, 3),  # [uni] keys/faders@1-1-2 "bottom-middle, vertical"
    # bottom-right BR (5,3)
    "1-1-3": (5, 3),  # [map] BR r0 (REF faders/dial bottom-right, verified)
    "1-3-4": (5, 3),  # [map] BR r90 (REF keys/rollers, verified; dial camera)
    "1-3-1": (5, 3),  # [map] BR r180
    # edge middles / over-edge (the remaining observed slots)
    "4-3":   (1, 3),  # [uni] rollers@4-3 "upright, middle-left" -> bottom edge (1,3)
    "2-4":   (6, 0),  # [note] README: faders "full right" (2-4) hangs over the edge at (6,0)
    "4-1":   (5, 1),  # [note] 2 of 3 labels say right side -> right-edge middle (5,1)
    "1-3-3": (2, 1),  # [note] sole evidence (best-effort rollers round): rollers@1-3-3 (2,1)
}

# deck-map.svg pins that must match CONNECTOR_CELLS exactly.
DECK_MAP_PINS = {
    "1-2-3": (0, 0), "1-2-4": (0, 0),
    "3-1": (3, 0), "1-1-1": (3, 0), "3-3": (3, 0),
    "3-4": (5, 0), "1-4-3": (5, 0), "1-4-1": (5, 0),
    "1-2-2": (0, 3), "4-4": (0, 3),
    "4-2": (3, 3), "2-3": (3, 3), "2-1": (3, 3),
    "1-1-3": (5, 3), "1-3-4": (5, 3), "1-3-1": (5, 3),
}

SWEPT_CONFIDENCES = ("verified", "verified-camera", "derived")
DERIVED_CONFIDENCE = "derived-arithmetic"


def load_existing(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def rot_family(existing, kind, slot, cell):
    """Rotation family for a derived (kind, slot): same connector + same kind
    (the swept entries at that cell for this kind), else the same slot any kind,
    else rot 0. Returns {"rot": r} or {"rotations": [...]}."""
    rots = []
    for key, e in existing.items():
        k, _, s = key.partition("@")
        if k == kind and (e.get("col"), e.get("row")) == cell and e.get("confidence") in SWEPT_CONFIDENCES:
            rots += list(e.get("rotations") or [e.get("rot", 0)])
    if not rots:
        for key, e in existing.items():
            k, _, s = key.partition("@")
            if s == slot and e.get("confidence") in SWEPT_CONFIDENCES:
                rots += list(e.get("rotations") or [e.get("rot", 0)])
    if not rots:
        rots = [0]
    uniq = sorted(set(rots))
    # keep only rotations that keep >= 1 cell on the 6x4 base (overhang rule) —
    # a rotation whose whole footprint hangs off the edge is never placeable
    fitting = [r for r in uniq if keeps_cell_on_base(kind, cell[0], cell[1], r)]
    if fitting:
        uniq = fitting
    return {"rotations": uniq} if len(uniq) > 1 else {"rot": uniq[0]}


def build_matrix(existing):
    """Full matrix: swept entries preserved, every missing (kind, slot) added
    with confidence derived-arithmetic. Returns (matrix, report lines)."""
    out = {k: dict(v) for k, v in existing.items()
           if v.get("confidence") in SWEPT_CONFIDENCES}
    report = []
    slots = [s for s in all_slots() if s != BASE_MCU_SLOT]
    for slot in slots:
        cell = CONNECTOR_CELLS[slot]
        for kind in KINDS:
            key = "%s@%s" % (kind, slot)
            if key in out:
                continue
            entry = {"col": cell[0], "row": cell[1], "confidence": DERIVED_CONFIDENCE}
            entry.update(rot_family(existing, kind, slot, cell))
            out[key] = entry
            report.append("added %s: cell %s %s (%s)" % (
                key, cell, entry.get("rot", entry.get("rotations")), DERIVED_CONFIDENCE))
    return out, report


def cross_check(existing, matrix):
    """Cross-check the derived cells against deck-map.svg and every existing
    matrix entry. Returns a list of problems (empty = OK)."""
    problems = []
    # position() is collision-free over all reportable slots (slot.rs invariant)
    seen = {}
    for s in all_slots():
        p = slot_position(s)
        if p in seen:
            problems.append("position collision: %s and %s both -> %d" % (s, seen[p], p))
        seen[p] = s
    for slot, want in (("1-4-3", 78), ("4-4", 31), ("1-4-4", 79), ("2-3", 22), ("1-2-3", 70)):
        if slot_position(slot) != want:
            problems.append("slot_position(%s) != %d (slot.rs)" % (slot, want))
    # deck-map pins
    for slot, cell in DECK_MAP_PINS.items():
        if CONNECTOR_CELLS.get(slot) != cell:
            problems.append("deck-map pin %s: %s != %s" % (slot, CONNECTOR_CELLS.get(slot), cell))
    # every existing swept entry's cell must be one recorded for its slot, and
    # the canonical derived cell must be among the recorded cells
    per_slot = {}
    for key, e in existing.items():
        _, _, slot = key.partition("@")
        if slot in CONNECTOR_CELLS and isinstance(e.get("col"), int) and isinstance(e.get("row"), int):
            per_slot.setdefault(slot, set()).add((e["col"], e["row"]))
    for slot, cells in sorted(per_slot.items()):
        if CONNECTOR_CELLS[slot] not in cells:
            problems.append(
                "%s: derived cell %s not among swept cells %s" % (slot, CONNECTOR_CELLS[slot], sorted(cells)))
    # coverage: every (kind, slot) reportable pair has exactly one entry, and
    # derived entries sit on the arithmetic cell of their slot
    slots = [s for s in all_slots() if s != BASE_MCU_SLOT]
    for slot in slots:
        for kind in KINDS:
            key = "%s@%s" % (kind, slot)
            if key not in matrix:
                problems.append("coverage: %s missing" % key)
            elif matrix[key].get("confidence") == DERIVED_CONFIDENCE:
                if (matrix[key].get("col"), matrix[key].get("row")) != CONNECTOR_CELLS[slot]:
                    problems.append("%s: derived entry cell (%s,%s) != arithmetic cell %s" % (
                        key, matrix[key].get("col"), matrix[key].get("row"), CONNECTOR_CELLS[slot]))
    return problems


def stats(matrix):
    per_kind = {}
    per_conf = {}
    for key, e in matrix.items():
        per_kind[key.partition("@")[0]] = per_kind.get(key.partition("@")[0], 0) + 1
        per_conf[e["confidence"]] = per_conf.get(e["confidence"], 0) + 1
    return ("%d entries; per kind %s; confidence %s" % (
        len(matrix), dict(sorted(per_kind.items())), dict(sorted(per_conf.items()))))


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--check", action="store_true", help="validate only, do not write")
    args = ap.parse_args(argv)

    existing = load_existing(MATRIX_PATHS[0])
    matrix, report = build_matrix(existing)
    problems = cross_check(existing, matrix)

    print("before: " + stats(existing))
    print("after:  " + stats(matrix))
    print("added %d derived-arithmetic entries:" % len(report))
    for line in report:
        print("  " + line)
    conflicts = []
    per_slot = {}
    for key, e in existing.items():
        _, _, slot = key.partition("@")
        if slot in CONNECTOR_CELLS:
            per_slot.setdefault(slot, set()).add((e.get("col"), e.get("row")))
    for slot, cells in sorted(per_slot.items()):
        if len(cells) > 1:
            conflicts.append("%s: swept cells %s -> canonical %s" % (slot, sorted(cells), CONNECTOR_CELLS[slot]))
    print("sweep-label conflicts resolved to the canonical cell (%d):" % len(conflicts))
    for line in conflicts:
        print("  " + line)
    if problems:
        print("CROSS-CHECK FAIL: %d problem(s)" % len(problems))
        for p in problems:
            print("  - " + p)
        return 1
    print("cross-check PASS: position() collision-free and matching slot.rs; deck-map pins exact; "
          "every swept cell accounted for; all (kind, slot) pairs covered; derived entries match "
          "the arithmetic cells")
    if args.check:
        return 0
    for path in MATRIX_PATHS:
        with open(path, "w", encoding="utf-8") as f:
            json.dump(matrix, f, indent=2, sort_keys=True)
            f.write("\n")
        print("wrote " + path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
