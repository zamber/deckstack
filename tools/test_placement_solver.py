#!/usr/bin/env python3
"""test_placement_solver.py — DS-123 solver tests. Run: python3 tools/test_placement_solver.py

(a) all permutations of the 5-module vdev reference set and all subsets,
    asserting no overlaps + every placement matches a matrix candidate +
    unplaced only when justified (no candidate fits / connector taken);
(b) vertical-orientation cases (6x4 -> 4x6): the mapping is the camera-verified
    DS-137 one — cell (col,row) -> (row, FLAT_COLS-1-col) (the vertical render is
    the facing view rotated 90 deg CCW; on the live vertical deck /dev/video1
    showed dial@1-2-3 at facing-view (0,0) and knobs@4-4 at (0,3), rendered at
    (0,5) and (3,5)) and rot -> (rot+90)%360;
(c) 2x2 in-place rotation cases (knobs/dial: all 4 rotations of a free 2x2).

Cross-checks crates/ds-vdev/tests/ds112_permutations.rs (28 connectors x 5 kinds
x 2 orientations at the transport level) against the solver's reference set:
crates/ds-vdev/src/hub.rs `reference_slot` — knobs 1-2-3, keys 2-3, faders 1-1-3,
rollers 3-3, dial 1-3-4.
"""

from __future__ import annotations

import itertools
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import placement_solver as ps

# The vdev reference set (crates/ds-vdev/src/hub.rs reference_slot).
REF_SET = [
    ("knobs", "1-2-3"),
    ("keys", "2-3"),
    ("faders", "1-1-3"),
    ("rollers", "3-3"),
    ("dial", "1-3-4"),
]
HUB_REF_SLOTS = {
    "knobs": "1-2-3",
    "keys": "2-3",
    "faders": "1-1-3",
    "rollers": "3-3",
    "dial": "1-3-4",
}

failures = []
checks = 0


def check(cond, msg):
    global checks
    checks += 1
    if not cond:
        failures.append(msg)
        print("FAIL:", msg)


def dev(pair):
    kind, slot = pair
    return {"kind": kind, "slot": slot, "connection": f"virtual:{kind}-{slot}"}


def solve_pairs(pairs, orientation="horizontal"):
    return ps.solve([dev(p) for p in pairs], orientation)


def assert_invariants(pairs, orientation, label):
    """No overlaps; every placement matches a matrix candidate; unplaced only
    when every candidate is off-base or overlaps, or the connector is taken."""
    res = solve_pairs(pairs, orientation)
    cols, rows = ps.grid_dims(orientation)
    occupied = {}
    for r in res:
        tag = f"{r['kind']}@{r['slot']}"
        if r.get("unplaced"):
            continue
        cells = {(c, r_) for (c, r_) in r["cells"]}
        on = ps.on_base(cells, cols, rows)
        check(len(on) >= 1, f"{label}: {tag} keeps >=1 cell on the {cols}x{rows} base")
        for cell in on:
            check(
                cell not in occupied,
                f"{label}: overlap at {cell} between {occupied.get(cell)} and {tag}",
            )
            occupied[cell] = tag
        cands = ps.candidates_for(ps.REFERENCE_MATRIX, r["kind"], r["slot"], orientation)
        check(
            any(c["col"] == r["col"] and c["row"] == r["row"] and c["rot"] == r["rotation"] for c in cands),
            f"{label}: {tag} placement ({r['col']},{r['row']},rot{r['rotation']}) matches a matrix candidate",
        )
    for r in res:
        if not r.get("unplaced"):
            continue
        tag = f"{r['kind']}@{r['slot']}"
        if "no matrix entry" in r["reason"] or "connector" in r["reason"]:
            continue
        cands = ps.candidates_for(ps.REFERENCE_MATRIX, r["kind"], r["slot"], orientation)
        check(bool(cands), f"{label}: unplaced {tag} has candidates but was not placed ({r['reason']})")
        justified = all(
            (not ps.on_base(ps.cells_of(c), cols, rows)) or (ps.cells_of(c) & set(occupied))
            for c in cands
        )
        check(justified, f"{label}: unplaced {tag} is justified (all candidates off-base/overlapping): {r['reason']}")
    return res, occupied


def test_a_permutations_and_subsets():
    # reference set matches the hub's rot0 anchors exactly (hub.rs reference_slot)
    for kind, slot in HUB_REF_SLOTS.items():
        check((kind, slot) in REF_SET, f"(a) reference set contains {kind}@{slot} (hub.rs reference_slot)")
    solves = 0
    for k in range(1, len(REF_SET) + 1):
        for subset in itertools.combinations(REF_SET, k):
            for perm in itertools.permutations(subset):
                assert_invariants(list(perm), "horizontal", f"(a) perm={perm}")
                solves += 1
    # subsets in vertical orientation too
    vsolves = 0
    for k in range(1, len(REF_SET) + 1):
        for subset in itertools.combinations(REF_SET, k):
            assert_invariants(list(subset), "vertical", f"(a-vertical) subset={subset}")
            vsolves += 1
    # the full reference set cannot fit (12+8+4+4+4 = 32 footprint cells > 24):
    # when something is unplaced, the grid must be genuinely full
    res, occupied = assert_invariants(REF_SET, "horizontal", "(a) full reference set")
    check(len(occupied) == 24, f"(a) full reference set leaves the grid genuinely full (got {len(occupied)}/24)")
    check(any(r.get("unplaced") for r in res), "(a) full reference set: not all 5 modules fit at once")
    # determinism: same input twice, and input order must not matter
    r1 = json.dumps(solve_pairs(REF_SET), sort_keys=True)
    r2 = json.dumps(solve_pairs(REF_SET), sort_keys=True)
    check(r1 == r2, "(a) deterministic: same input -> same output")
    by_dev = lambda res: {f"{r['kind']}@{r['slot']}": r for r in res}
    check(
        by_dev(solve_pairs(REF_SET)) == by_dev(solve_pairs(list(reversed(REF_SET)))),
        "(a) permutation-invariant: reversed input gives identical per-device placements",
    )
    print(f"PASS (a) permutations+subsets: {solves} horizontal solves, {vsolves} vertical solves, "
          f"full-set occupancy {len(occupied)}/24, all invariants hold")


def test_b_vertical_transpose():
    # DS-137 camera-verified vertical mapping: the 4x6 render is the facing view
    # rotated 90 deg CCW, so a flat cell (c,r) maps to (r, FLAT_COLS-1-c) and a
    # rotation shifts by +90 (CCW-positive). Live-deck camera anchors (base
    # vertical, /dev/video1 facing view): dial@1-2-3 sat at facing (0,0) ->
    # render (0,5); knobs@4-4 sat at facing (0,3) -> render (3,5).
    check(ps.map_cell(0, 0, "vertical") == (0, ps.FLAT_COLS - 1),
          "(b) map_cell(0,0,vertical) == (0,5) (camera: dial@1-2-3 at facing top-left)")
    check(ps.map_cell(0, 3, "vertical") == (3, ps.FLAT_COLS - 1),
          "(b) map_cell(0,3,vertical) == (3,5) (camera: knobs@4-4 at facing bottom-left)")
    check(ps.map_cell(5, 3, "vertical") == (3, 0),
          "(b) map_cell(5,3,vertical) == (3,0) (facing bottom-right -> render top-right)")
    check(ps.map_rot(0, "vertical") == 90 and ps.map_rot(90, "vertical") == 180
          and ps.map_rot(270, "vertical") == 0,
          "(b) map_rot shifts +90 mod 360 under vertical")
    check(ps.map_cell(2, 1, "horizontal") == (2, 1) and ps.map_rot(90, "horizontal") == 90,
          "(b) horizontal mapping is the identity")
    extra = [("keys", "1-3-4"), ("rollers", "1-3-4"), ("dial", "1-1-3"),
             ("faders", "2-4"), ("keys", "4-2"), ("knobs", "1-4-3"), ("knobs", "1-1-1")]
    for pair in REF_SET + extra:
        rh = solve_pairs([pair], "horizontal")[0]
        rv = solve_pairs([pair], "vertical")[0]
        cols, rows = ps.grid_dims("vertical")
        check((cols, rows) == (4, 6), "(b) vertical grid is 4x6 (SALON-001 finding 1)")
        check(not rh.get("unplaced") and not rv.get("unplaced"),
              f"(b) {pair} placeable alone in both orientations")
        # the vertical candidate set is the image of the horizontal one under the
        # camera-verified mapping: module cell (c,r) -> (r, FLAT_COLS-1-c), rot+90,
        # so a horizontal candidate (col,row,w,h,rot) maps to the vertical candidate
        # with top-left (row, FLAT_COLS-1-col-w+1), size (h,w), rot+90
        hc = ps.candidates_for(ps.REFERENCE_MATRIX, pair[0], pair[1], "horizontal")
        vc = ps.candidates_for(ps.REFERENCE_MATRIX, pair[0], pair[1], "vertical")
        want = {(c["row"], ps.FLAT_COLS - 1 - c["col"] - c["w"] + 1,
                 (c["rot"] + 90) % 360, c["h"], c["w"]) for c in hc}
        got = {(c["col"], c["row"], c["rot"], c["w"], c["h"]) for c in vc}
        check(got == want,
              f"(b) {pair}: vertical candidates are the camera-mapped horizontal ones "
              f"(got {sorted(got)}, want {sorted(want)})")
    # end-to-end camera anchors on the live vertical deck (base vertical, rev ~794k,
    # /dev/video1 facing view: dial@1-2-3 at (0,0), knobs@4-4 at (0,3)) — the full
    # DS-122/DS-138 matrix entries must camera-map to render cells (0,5) and (3,5)
    here = os.path.dirname(os.path.abspath(__file__))
    with open(os.path.join(here, "..", "docs", "discovery", "salon-001", "placement-matrix.json")) as f:
        full = json.load(f)
    for kind, slot, want_cc in (("knobs", "4-4", (3, 5)), ("dial", "1-2-3", (0, 5))):
        if f"{kind}@{slot}" not in full:
            continue
        e = full[f"{kind}@{slot}"]
        check(ps.map_cell(e["col"], e["row"], "vertical") == want_cc,
              f"(b) camera anchor {kind}@{slot}: flat ({e['col']},{e['row']}) -> vertical {want_cc}")
        r = ps.solve([dev((kind, slot))], "vertical", matrix=full, connector_semantics=True)[0]
        check(not r.get("unplaced"), f"(b) camera anchor {kind}@{slot} places vertical (got {r.get('reason')})")
        cands = ps.candidates_for(full, kind, slot, "vertical", connector_semantics=True)
        check(any(c["col"] == r["col"] and c["row"] == r["row"] and c["rot"] == r["rotation"] for c in cands),
              f"(b) camera anchor {kind}@{slot} vertical placement is a matrix candidate")
    res, occupied = assert_invariants(REF_SET, "vertical", "(b) full reference set vertical")
    print(f"PASS (b) vertical mapping (camera-verified DS-137): {len(REF_SET) + len(extra)} single-module cases "
          f"+ full reference set ({len(occupied)}/24 cells occupied), all invariants hold")


def test_c_2x2_in_place_rotation():
    cands = ps.candidates_for(ps.REFERENCE_MATRIX, "knobs", "1-2-3", "horizontal")
    check(sorted(c["rot"] for c in cands) == [0, 90, 180, 270],
          "(c) knobs 2x2: all 4 rotations of the free 2x2 area are candidates")
    r = solve_pairs([("knobs", "1-2-3")], "horizontal")[0]
    check((r["col"], r["row"], r["rotation"]) == (0, 0, 0),
          f"(c) knobs horizontal picks (0,0,rot0) by orientation bias + tie-break (got {r})")
    rv = solve_pairs([("knobs", "1-2-3")], "vertical")[0]
    check(rv["rotation"] == 90 and (rv["col"], rv["row"]) == (0, ps.FLAT_COLS - 2),
          f"(c) knobs vertical picks rot90 in place at (0,{ps.FLAT_COLS - 2}) (camera-mapped cell of (0,0) is (0,5)) "
          f"(got rot{rv['rotation']} at {rv['col']},{rv['row']})")
    rd = solve_pairs([("dial", "1-3-4")], "horizontal")[0]
    check((rd["col"], rd["row"], rd["rotation"]) == (4, 2, 0),
          f"(c) dial picks (4,2,rot0) (got {rd['col']},{rd['row']},rot{rd['rotation']})")
    # 2x2 rotation in place next to a placed keys module: keys@2-3 occupies the
    # bottom-left 4x3, dial@1-3-4's 2x2 at (4,2) is free and rotates in place
    res, _ = assert_invariants([("keys", "2-3"), ("dial", "1-3-4")], "horizontal", "(c) keys+dial")
    dial = next(r for r in res if r["kind"] == "dial")
    check(not dial.get("unplaced") and dial["rotation"] in (0, 90, 180, 270)
          and (dial["col"], dial["row"]) == (4, 2),
          f"(c) dial rotates in place at (4,2) next to keys (got {dial})")
    print("PASS (c) 2x2 in-place rotation: knobs/dial generate all 4 rotations, "
          "orientation bias picks rot0 horizontal / rot90 vertical")


def test_d_edge_cases():
    # overhang: >=1 cell on the base, the rest may hang off the edge
    r = solve_pairs([("keys", "4-2")], "horizontal")[0]
    cells = {(c, rr) for (c, rr) in r["cells"]}
    on = ps.on_base(cells, 6, 4)
    check(len(cells) == 12 and len(on) == 8,
          f"(d) keys@4-2 overhangs the right edge with 8/12 cells on the base (got {len(on)})")
    r = solve_pairs([("knobs", "1-1-1")], "horizontal")[0]
    on = ps.on_base({(c, rr) for (c, rr) in r["cells"]}, 6, 4)
    check((r["col"], r["row"]) == (2, -1) and len(on) == 2,
          "(d) knobs@1-1-1 overhangs the top edge with 2 cells on the base")
    # a candidate fully off the base is never accepted
    off = {"col": 6, "row": 0, "rot": 0, "w": 2, "h": 2}
    check(not ps.on_base(ps.cells_of(off), 6, 4), "(d) fully off-base candidate rejected")
    # one module per connector: same slot twice -> second unplaced, connector taken
    res = solve_pairs([("faders", "1-1-3"), ("dial", "1-1-3")], "horizontal")
    dial = next(r for r in res if r["kind"] == "dial")
    check(dial.get("unplaced") and "connector" in dial["reason"],
          f"(d) duplicate slot: dial unplaced, connector taken (got {dial.get('reason')})")
    # unknown slot -> unplaced with reason, never overlapped
    res = solve_pairs([("keys", "9-9")], "horizontal")
    check(res[0].get("unplaced") and "no matrix entry" in res[0]["reason"],
          "(d) unknown slot 9-9 unplaced with 'no matrix entry'")
    # every inline matrix entry is individually placeable and matches a candidate
    for key in sorted(ps.REFERENCE_MATRIX):
        kind, slot = key.split("@")
        res, _ = assert_invariants([(kind, slot)], "horizontal", f"(d) matrix entry {key}")
        check(not res[0].get("unplaced"), f"(d) matrix entry {key} places alone")
    print("PASS (d) edge cases: overhang (>=1 cell on base), duplicate slot, unknown slot, "
          f"{len(ps.REFERENCE_MATRIX)} matrix entries placeable alone")


def test_e_full_matrix_connector_semantics_camera():
    """DS-122 placement-matrix.json in connector-cell semantics (the webapp's
    topLeftOf semantics, mirrored by ps.top_left_from_connector) must reproduce
    the camera-verified placements from verification-ds124.md §4-5."""
    here = os.path.dirname(os.path.abspath(__file__))
    with open(os.path.join(here, "..", "docs", "discovery", "salon-001", "placement-matrix.json")) as f:
        matrix = json.load(f)
    # real deck config seen by the webcam (SALON-003): keys 2-2, knobs 1-4-3,
    # rollers 1-1-4, dial 1-3-4, faders unplugged
    devs = [dev(p) for p in [("keys", "2-2"), ("knobs", "1-4-3"), ("rollers", "1-1-4"), ("dial", "1-3-4")]]
    res = ps.solve(devs, "horizontal", matrix=matrix, connector_semantics=True)
    by = {r["kind"]: r for r in res}
    check(all(not r.get("unplaced") for r in res),
          f"(e) real-deck config places all 4 modules: {[r.get('reason') for r in res if r.get('unplaced')]}")
    check((by["keys"]["col"], by["keys"]["row"]) == (0, 0), "(e) keys@2-2 top-left (0,0)")
    check((by["knobs"]["col"], by["knobs"]["row"]) == (4, 0), "(e) knobs@1-4-3 top-right (4,0)")
    check((by["rollers"]["col"], by["rollers"]["row"]) == (0, 3) and by["rollers"]["rotation"] % 180 == 90,
          f"(e) rollers@1-1-4 bottom-left horizontal (0,3) rot90/270, got {(by['rollers']['col'], by['rollers']['row'], by['rollers']['rotation'])}")
    check((by["dial"]["col"], by["dial"]["row"]) == (4, 2), "(e) dial@1-3-4 bottom-right (4,2)")
    # no overlaps in the combined real-deck layout
    occupied = set()
    for r in res:
        cells = {tuple(c) for c in r["cells"]}
        check(not (cells & occupied), f"(e) no overlap at {r['kind']}")
        occupied |= cells
    # ref anchors still land on their README seatings under connector semantics
    # (keys@1-3-4 is "bottom-right, keys VERTICAL" in the ref sweep: portrait
    # 3x4 footprint at (3,0)-(5,3) after the DS-143 rotation re-anchor)
    ref_expect = {"knobs@1-2-3": (0, 0), "keys@1-3-4": (3, 0), "faders@1-1-3": (4, 0),
                  "rollers@1-3-4": (5, 0), "dial@1-1-3": (4, 2)}
    for key, want in ref_expect.items():
        kind, slot = key.split("@")
        r = ps.solve([dev((kind, slot))], "horizontal", matrix=matrix, connector_semantics=True)[0]
        check(not r.get("unplaced") and (r["col"], r["row"]) == want,
              f"(e) ref {key} -> top-left {want}, got {(r.get('col'), r.get('row'))}")
    # DS-143: the physical rotation invariant — knobs@4-4 (bottom-left connector,
    # base horizontal) renders at rot 180, not the orientation-bias rot 0 (the
    # live repro: the knob triangle was 180 deg off)
    r = ps.solve([dev(("knobs", "4-4"))], "horizontal", matrix=matrix, connector_semantics=True)[0]
    check((r["col"], r["row"], r["rotation"]) == (0, 2, 180),
          f"(e) DS-143 knobs@4-4 -> (0,2,rot180) by matrix-rot preference (got {(r.get('col'), r.get('row'), r.get('rotation'))})")
    # DS-172 (owner ground truth, no camera): keys@1-3-2 at the top-right
    # connector cell (5,0) is rot 90, not the session-label-derived 0 — with
    # salon's push formula (rot-90)%360 CW, rot 0 rendered the keys screen
    # pointing LEFT after the owner rotated the module 90 deg onto the top
    # edge; rot 90 pushes 0 = upright. Regression pins:
    check(matrix["keys@1-3-2"]["rot"] == 90,
          f"(e) DS-172 matrix keys@1-3-2 rot == 90 (got {matrix['keys@1-3-2'].get('rot')})")
    check((matrix["keys@1-3-2"]["rot"] - 90) % 360 == 0,
          "(e) DS-172 (rot-90)%360 == 0 for keys@1-3-2 (salon pushes upright)")
    r = ps.solve([dev(("keys", "1-3-2"))], "horizontal", matrix=matrix, connector_semantics=True)[0]
    check((r["col"], r["row"], r["rotation"]) == (3, 0, 90),
          f"(e) DS-172 keys@1-3-2 -> connector (5,0) rot 90 => footprint top-left (3,0) portrait, "
          f"got {(r.get('col'), r.get('row'), r.get('rotation'))}")
    # DS-143/DS-146 live config (keys@1-3-2, dial@1-2-3, knobs@4-4; the rollers
    # slot 1-3-3 is unplaceable next to the portrait keys, as on the live deck)
    res = ps.solve([dev(p) for p in [("keys", "1-3-2"), ("dial", "1-2-3"), ("knobs", "4-4")]],
                   "horizontal", matrix=matrix, connector_semantics=True)
    by = {r["kind"]: r for r in res}
    check(all(not r.get("unplaced") for r in res),
          f"(e) DS-143/DS-172 live config places all 3 modules: {[r.get('reason') for r in res if r.get('unplaced')]}")
    check((by["keys"]["col"], by["keys"]["row"], by["keys"]["rotation"]) == (3, 0, 90),
          f"(e) DS-172 live keys@1-3-2 at (3,0) rot 90, got "
          f"{(by['keys'].get('col'), by['keys'].get('row'), by['keys'].get('rotation'))}")
    occ = set()
    for r in res:
        cells = {tuple(c) for c in r["cells"]}
        check(not (cells & occ), f"(e) DS-143 live config: no overlap at {r['kind']}")
        occ |= cells
    # DS-146 camera: rollers@4-2 sits FULLY on the bottom row at cells (2,3)-(5,3)
    # (connector cell (2,3), rot 90) — the webcam shows the module's left end
    # aligned with the keys module's left edge and its right end at the base's
    # right edge, so the old connector cell (3,3) rendered it one cell too far
    # right, overhanging col 6 off the 6-wide grid
    rr = ps.solve([dev(("rollers", "4-2"))], "horizontal", matrix=matrix, connector_semantics=True)[0]
    check((rr["col"], rr["row"], rr["rotation"]) == (2, 3, 90),
          f"(e) DS-146 rollers@4-2 at connector (2,3) fully on the bottom row extending right, "
          f"got {(rr.get('col'), rr.get('row'), rr.get('rotation'))}")
    check(all(0 <= c < 6 for c, _ in rr["cells"]),
          f"(e) DS-146 rollers@4-2 keeps every cell on the 6-wide base: {rr['cells']}")
    print("PASS (e) full matrix, connector-cell semantics, camera-verified real-deck layout "
          "(keys TL, knobs TR, rollers BL horizontal, dial BR; ref anchors on their seatings)")


def main():
    test_a_permutations_and_subsets()
    test_b_vertical_transpose()
    test_c_2x2_in_place_rotation()
    test_d_edge_cases()
    test_e_full_matrix_connector_semantics_camera()
    print(f"--- {checks} checks, {len(failures)} failures ---")
    if failures:
        print("PLACEMENT SOLVER TESTS FAILED")
        return 1
    print("ALL PLACEMENT SOLVER TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
