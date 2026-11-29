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

DS-143 (rotation anchor): every entry's rotation is re-derived from the
PHYSICAL invariant, not from the session-relative sweep labels: the module's
corner indicator (fixed standard per kind at rot 0: knobs/faders/rollers/dial =
TR, keys = TL) must sit at an OUTWARD corner of the connector cell (the cell is
the module's outward corner; the connector plug is at the diagonally opposite,
center-nearest corner). I.e. rot is valid iff
`rot_corner(I0[kind], rot) in outward_corners(col, row)`. Entries whose listed
rotation already satisfies the invariant keep it; violating entries (e.g. all
knobs at bottom-edge cells, reported 180 deg off on the live deck) are re-set
to the invariant rotation. `cross_check` (run by --check) audits all 135
entries against this invariant.

Outputs (kept in sync):
  docs/discovery/salon-001/placement-matrix.json
  (DS-149) crates/ds-device/assets/placement-matrix.json, via --sync-crate

DS-158: the preview webapp embeds NO copy anymore (placement is daemon-owned) —
clients/preview-web/placement-matrix.json was deleted and is not a sync target;
--check fails if it reappears.

DS-172 (2026-11-29): owner-ground-truth rot pins (OWNER_ROT_PINS) — keys@1-3-2
and keys@1-4-3 at the top-right connector cell (5,0) are rot 90, not the
session-label-derived 0 (screens pointed left after a 90 deg rotation; see
docs/tickets/2026-11-29-ds172-matrix-rot-audit.md). PINNED_CELLS relaxes the
outward-corner rule for those cells (the indicator may sit at the cell's
center-facing corner at top-row cells; the DS-143 horizontal-edge reading was
taken under the mirrored camera).

Run: python3 tools/gen_placement_matrix.py [--check]
  --check   validate only (cross-checks + DS-143 invariant audit), do not write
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
]
# DS-149: the ds-device crate embeds its own generated copy
# (crates/ds-device/src/placement.rs includes it); --sync-crate writes it and
# --check fails if any copy drifts from the generated matrix.
CRATE_MATRIX_PATH = os.path.join(REPO, "crates", "ds-device", "assets", "placement-matrix.json")
# DS-158: the preview webapp embeds no matrix copy anymore (daemon-owned
# placement); --check fails if this stale file reappears.
WEBAPP_MATRIX_PATH = os.path.join(REPO, "clients", "preview-web", "placement-matrix.json")

BASE_MCU_SLOT = "1-4-4"  # crates/ds-device/src/slot.rs BASE_MCU_SLOT

# Module kinds a module can report (USB pids 2516:01fe/0200/0202/0204/0206).
KINDS = ["keys", "faders", "knobs", "rollers", "dial"]

# rot-0 footprints (w x h cells), owner-measured (DS-122).
FOOTPRINT = {"keys": (4, 3), "knobs": (2, 2), "dial": (2, 2), "rollers": (1, 4), "faders": (2, 4)}

# Corner indicator at rot 0 per kind (README "Reference (rot0) anchors per module").
I0 = {"keys": "TL", "knobs": "TR", "faders": "TR", "rollers": "TR", "dial": "TR"}
OPP = {"TL": "BR", "BR": "TL", "TR": "BL", "BL": "TR"}
CCW = {"TL": "BL", "BL": "BR", "BR": "TR", "TR": "TL"}  # corner cycle under +90 deg CCW

# DS-172 (2026-11-29, owner ground truth, no camera — the camera feed is
# mirrored and muddied the DS-143 reading): keys@1-3-2 seated on the TOP edge
# (connector cell (5,0)) rotated 90 deg rendered its screen pointing LEFT with
# the old "derived" rot 0 (salon pushes CW=(rot-90)%360: rot 0 -> 90 CCW = left).
# The correct rot is 90 (pushed 0 = upright). The old value came from the
# session-relative sweep label ("top-right, keys vertical"). Cross-slot
# arithmetic agrees: keys@1-3-4 (bottom-right r90 port) is verified rot 90, and
# slot 1-4-3 is the top-right r90 port (knobs@1-4-3 = 90), so keys@1-4-3 = 90.
# These pins are applied AFTER rederive_rotations (final authority) and their
# cells are treated as ambiguous by outward_corners (PINNED_CELLS) because the
# DS-143 outward-corner reading is not a necessary condition at top-row cells:
# the indicator can sit at the cell's center-facing corner there (diagonally
# opposite the plug at the deck-edge corner).
OWNER_ROT_PINS = {
    "keys@1-3-2": 90,  # owner GT 2026-11-29 19:55 (ticket docs/tickets/2026-11-29-ds172-matrix-rot-audit.md)
    "keys@1-4-3": 90,  # cross-slot: TR r90 port; knobs@1-4-3 = 90, keys@1-3-4 (BR r90) = 90 verified
}
PINNED_CELLS = {("keys", 5, 0)}
PIN_SOURCE = ("DS-172 owner ground truth / cross-slot r90-port arithmetic "
              "(docs/tickets/2026-11-29-ds172-matrix-rot-audit.md)")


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


# ---- DS-143: the physical rotation invariant -------------------------------
# The connector cell (col,row) is the module's OUTWARD corner (on the deck
# edge); the corner indicator (I0 per kind at rot 0) must sit at an outward
# corner of that cell, diagonally opposite the connector plug (which sits at
# the center-nearest corner). rot is CCW-positive, so the indicator corner at
# rot is rot_corner(I0[kind], rot).

CORNER_IDX = {"TL": 0, "TR": 1, "BR": 2, "BL": 3}


def outward_corners(col, row, cols=6, rows=4, kind=None):
    """The outward-pointing grid corners at a connector cell. A GRID-CORNER cell
    (one of the four corners of the base) is unambiguous: the outward corners are
    the two corners of its horizontal deck edge (top edge for row 0, bottom edge
    for the last row). Non-corner cells (edge-middle connectors, interior) are
    ambiguous — the indicator rule in top_left_from_connector picks the corner
    that keeps the footprint on the base. DS-172: PINNED_CELLS are treated as
    ambiguous too — at top-row cells the owner-verified seating puts the
    indicator at the cell's center-facing corner (diagonally opposite the plug
    at the deck-edge corner), so the horizontal-edge reading is not necessary
    there."""
    if kind is not None and (kind, col, row) in PINNED_CELLS:
        return None
    on_top = row <= 0
    on_bottom = row >= rows - 1
    on_left = col <= 0
    on_right = col >= cols - 1
    if on_top and (on_left or on_right):
        return {"TL", "TR"}
    if on_bottom and (on_left or on_right):
        return {"BL", "BR"}
    return None  # ambiguous cell: any corner keeping the footprint on-base


def keeps_indicator_on_base(kind, col, row, rot, cols=6, rows=4):
    """The module seated with its corner INDICATOR at the connector cell
    (col,row), rotation rot, keeps >= 1 footprint cell on the grid."""
    w, h = FOOTPRINT[kind]
    wp, hp = (h, w) if rot % 180 else (w, h)
    corner = rot_corner(I0[kind], rot)
    ox, oy = {"TL": (0, 0), "TR": (wp - 1, 0), "BR": (wp - 1, hp - 1), "BL": (0, hp - 1)}[corner]
    c0, r0 = col - ox, row - oy
    return any(0 <= c0 + i < cols and 0 <= r0 + j < rows for i in range(wp) for j in range(hp))


def invariant_rots(kind, col, row, cols=6, rows=4):
    """DS-143: every rotation that places the corner indicator at an outward
    corner of the connector cell. Grid-corner cells: the indicator must be one
    of the two corners of the cell's horizontal deck edge (the connector cell is
    the module's outward corner; the plug sits diagonally opposite at the
    center-nearest corner). Ambiguous (edge-middle/interior) cells: any
    rotation whose indicator-corner placement keeps >= 1 cell on the base."""
    ow = outward_corners(col, row, cols, rows, kind)
    if ow is not None:
        rots = [r for r in (0, 90, 180, 270) if rot_corner(I0[kind], r) in ow]
    else:
        rots = [r for r in (0, 90, 180, 270) if keeps_indicator_on_base(kind, col, row, r, cols, rows)]
    fitting = [r for r in rots if keeps_cell_on_base(kind, col, row, r, cols, rows)]
    return fitting or rots


def rederive_rotations(matrix):
    """DS-143 fix: for every entry, keep the listed rotation(s) that satisfy the
    invariant; if none does, re-set the entry to the invariant rotation
    (smallest, deterministic). Returns (matrix, list of fixed keys with details)."""
    fixed = []
    for key, e in matrix.items():
        kind = key.partition("@")[0]
        if kind not in I0 or not isinstance(e.get("col"), int) or not isinstance(e.get("row"), int):
            continue
        inv = invariant_rots(kind, e["col"], e["row"])
        listed = e.get("rotations") if "rotations" in e else ([e["rot"]] if "rot" in e else [])
        keep = [r for r in listed if r in inv]
        if keep == listed and listed:
            continue
        new = keep or [min(inv)]
        fixed.append("%s: %s -> %s (cell (%d,%d), invariant %s)" % (
            key, listed or None, new, e["col"], e["row"], inv))
        if "rotations" in e:
            del e["rotations"]
        if len(new) == 1:
            e["rot"] = new[0]
        else:
            e["rotations"] = new
    return matrix, fixed


def invariant_violations(matrix, cols=6, rows=4):
    """DS-143 audit: every entry must list at least one rotation that places the
    indicator at an outward corner of its connector cell. Returns problem lines."""
    problems = []
    for key, e in sorted(matrix.items()):
        kind = key.partition("@")[0]
        if kind not in I0 or not isinstance(e.get("col"), int) or not isinstance(e.get("row"), int):
            continue
        inv = invariant_rots(kind, e["col"], e["row"], cols, rows)
        listed = e.get("rotations") if "rotations" in e else ([e["rot"]] if "rot" in e else [])
        if not any(r in inv for r in listed):
            problems.append("DS-143 invariant: %s cell (%s,%s) rotations %s, indicator corner must be "
                            "at an outward corner (invariant rotations %s)" % (key, e["col"], e["row"], listed, inv))
    return problems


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
# DS-146 (2026-11-29): the canonical table stays slot-keyed (the deck-map pins
# come from the knob sweep), but a KIND may override its connector cell from the
# camera: rollers@4-2 is pinned at (2,3) rot 90 "verified-camera" — the webcam
# shows the rollers fully on the bottom row (cells (2,3)-(5,3), left end aligned
# with the keys module's left edge), not overhanging at (3,3)-(6,3) as the
# canonical cell (3,3) renders it. Swept/camera entries are preserved verbatim
# by build_matrix, so the override survives regeneration; cross_check only
# requires the canonical cell to remain among the slot's recorded cells.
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
        if key in OWNER_ROT_PINS:
            continue  # DS-172: owner pins must not leak into other entries' families (idempotent rebuilds)
        k, _, s = key.partition("@")
        if k == kind and (e.get("col"), e.get("row")) == cell and e.get("confidence") in SWEPT_CONFIDENCES:
            rots += list(e.get("rotations") or [e.get("rot", 0)])
    if not rots:
        for key, e in existing.items():
            if key in OWNER_ROT_PINS:
                continue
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
    with confidence derived-arithmetic, then DS-143: every entry's rotation
    re-derived from the physical invariant (violations fixed). Returns
    (matrix, report lines)."""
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
    out, fixed = rederive_rotations(out)
    report.extend("DS-143 rotation re-anchored: " + f for f in fixed)
    # DS-172: owner-ground-truth pins are the final authority (applied after
    # re-derivation; their cells are ambiguous in invariant_rots via
    # PINNED_CELLS, so the pins also pass the invariant audit).
    for key, rot in OWNER_ROT_PINS.items():
        if key in out:
            e = out[key]
            e.pop("rotations", None)
            e["rot"] = rot
            # upgrade to verified only when the entry was sweep-observed (in a
            # CSV) — validate_matrix check 4 requires non-CSV keys to keep
            # confidence verified-camera/derived-arithmetic
            if e.get("confidence") in SWEPT_CONFIDENCES:
                e["confidence"] = "verified"
            e["source"] = PIN_SOURCE
            report.append("DS-172 owner pin: %s -> rot %d (cell (%d,%d))" % (
                key, rot, e["col"], e["row"]))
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
    # DS-143: every entry's rotation places the corner indicator at an outward
    # corner of its connector cell (physical invariant, not session labels)
    problems.extend(invariant_violations(matrix))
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
    ap.add_argument("--check", action="store_true", help="validate only, do not write; also fails if any existing matrix copy drifts")
    ap.add_argument("--sync-crate", action="store_true",
                    help="also write the ds-device crate asset (crates/ds-device/assets/placement-matrix.json)")
    args = ap.parse_args(argv)

    existing = load_existing(MATRIX_PATHS[0])
    matrix, report = build_matrix(existing)
    problems = cross_check(existing, matrix)
    # DS-143 audit of the matrix AS IT EXISTS on disk (before re-derivation):
    # every entry must place the corner indicator at an outward corner of its
    # connector cell; violations are listed and re-anchored by build_matrix.
    existing_viol = invariant_violations(existing)
    for v in existing_viol:
        print("AUDIT " + v)

    print("before: " + stats(existing))
    print("after:  " + stats(matrix))
    print("added %d derived-arithmetic entries:" % len(report))
    for line in report:
        print("  " + line)
    n_ds143 = sum(1 for l in report if l.startswith("DS-143"))
    print("DS-143: %d rotation(s) re-anchored to the physical invariant (%d violations in the on-disk matrix)"
          % (n_ds143, len(existing_viol)))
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
          "the arithmetic cells; DS-143: all entries satisfy the corner-indicator invariant")
    if args.check:
        want = json.dumps(matrix, indent=2, sort_keys=True) + "\n"
        if os.path.exists(WEBAPP_MATRIX_PATH):
            print("DRIFT: %s reappeared — the webapp embeds no matrix since DS-158; delete it"
                  % WEBAPP_MATRIX_PATH)
            return 1
        for path in MATRIX_PATHS[1:] + [CRATE_MATRIX_PATH]:
            if not os.path.exists(path):
                print("DRIFT: %s is missing (run with --sync-crate)" % path)
                return 1
            with open(path, encoding="utf-8") as f:
                if f.read() != want:
                    print("DRIFT: %s differs from the generated matrix (re-run the generator)" % path)
                    return 1
        print("sync check PASS: salon and crate copies match the generated matrix "
              "(webapp copy deleted in DS-158)")
        return 0
    paths = list(MATRIX_PATHS)
    if args.sync_crate:
        paths.append(CRATE_MATRIX_PATH)
    for path in paths:
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as f:
            json.dump(matrix, f, indent=2, sort_keys=True)
            f.write("\n")
        print("wrote " + path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
