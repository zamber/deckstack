# Ticket DS-172 — keys@top-rotated matrix rot is wrong; screens point left after rotating a module 90°

Date: 2026-11-29. Type: bug fix in the placement matrix (generator is the
canonical source). Ownership: `docs/discovery/salon-001/placement-matrix.json`,
`tools/gen_placement_matrix.py`, `tools/test_placement_solver.py`,
`crates/ds-device/assets/placement-matrix.json` (via `--sync-crate`),
`docs/discovery/salon-001/README.md`, `docs/discovery/salon-001/verification-ds172*`,
this ticket. Repo `/var/home/catwars/repos/deckstack`, branch main.

## Symptom (owner ground truth, 2026-11-29 ~19:55 CET)

Live daemon `/preview/api/state` (rev 24462): keys@slot `1-3-2` ->
placement `(col 2, row 0) rot 0`, base horizontal. Matrix entry
`keys@1-3-2` = connector cell `(5,0)` rot `0`, confidence `"derived"`.

Owner rotated the keys module 90° and seated it on the TOP edge (slot 1-3-2);
the keys screen renders pointing LEFT (content 90° CCW off). With salon-deck's
DS-171 push formula `pushed CW = (rot - 90) % 360`, rot 0 gives -90 CW = 90 CCW
= pointing left — exactly the symptom. **The correct rot for keys@1-3-2 is
90** (then pushed = 0 CW = upright). The `"derived"` rot for this slot is
wrong: it came from the session-relative sweep label ("top-right, keys
vertical") mapped through the old ref anchor, which DS-143 already flagged as
unreliable.

Alternative hypothesis (stale salon-deck rot after reseat): **disproved** —
`journalctl --user -u salon-deck.service` 19:53–19:55 shows only daemon-sourced
device passes (`placement backend daemon`), and `:8766/state.json` at
2026-11-29 ~20:0x shows salon keys@1-3-2 = `(2,0) rot 0`, identical to the
daemon's rev-24464 placement (`source=event`). Salon has no local solver since
DS-160 (alpha), so the wrong rot originates in the matrix, not in salon.

## Audit method (no camera)

1. DS-143 invariant (corner indicator diagonally opposite the connector; the
   connector cell is the module's outward corner) as checked by
   `docs/discovery/salon-001/validate_matrix.py` / `gen_placement_matrix.py`.
2. Verified reference entries (knobs@1-2-3 (0,0) rot 0, keys@1-3-4 (5,3)
   rot 90, faders@1-1-3 / rollers@1-3-4 / dial@1-1-3 (5,3) rot 180,
   verified-camera rollers@1-1-4, dial@1-3-4, rollers@4-2).
3. Owner ground truth: keys@1-3-2 = rot 90.
4. Cross-slot arithmetic: same physical seating reached from different slots
   must agree; same connector + same kind => same rotation family
   (`rot_family`); slot 1-4-3 is the top-right r90 port and knobs@1-4-3 = 90.

Scope of the audit: all 135 entries, keys@* first, then knobs/dial/rollers/
faders entries with confidence derived/derived-arithmetic at TOP-row
connectors (row 0), where the symptom appears.

## Fix

In `tools/gen_placement_matrix.py` (canonical source):

- `OWNER_ROT_PINS = {"keys@1-3-2": 90}` applied to the swept entry before
  `rot_family()`, so derived entries at the same connector cell (5,0)
  inherit the corrected family; confidence upgraded to `verified` with a
  `source` note.
- The DS-143 outward-corner reading was taken under the mirrored camera and is
  not a necessary condition: at top-row cells the indicator can sit at the
  center-facing corner (owner-verified at (5,0)). `outward_corners()` now
  treats pinned cells (`PINNED_CELLS`) as ambiguous (any corner keeping >= 1
  footprint cell on the base), so the pin validates; all other cells keep the
  DS-143 rule unchanged.
- Regenerate `docs/discovery/salon-001/placement-matrix.json` +
  `--sync-crate` → `crates/ds-device/assets/placement-matrix.json`; record the
  change + reasoning in `docs/discovery/salon-001/README.md`.
- `tools/test_placement_solver.py`: update any pin of the old keys@1-3-2 rot;
  add a regression: keys@1-3-2 rot == 90 and `(rot - 90) % 360 == 0` for that
  slot.

## Acceptance criteria

- `python3 tools/gen_placement_matrix.py --check` PASS (incl. sync check),
  `python3 docs/discovery/salon-001/validate_matrix.py` PASS,
  `python3 tools/test_placement_solver.py` ALL PASSED (incl. the new
  keys@1-3-2 regression), `cargo test -p ds-device` green.
- Deploy: `cargo build --release -p ds-daemon`, back up the installed binary to
  `ds-daemon.pre-ds172-20261129`, install, `systemctl --user restart
  deckstack.service` ONLY (salon-deck not restarted; it follows the events).
- Read-only verification: `/preview/api/state` shows keys@1-3-2 rot 90
  (col/row recomputed), salon `:8766/state.json` follows, preview webapp
  (`tools/preview_link.py`) shows the new rot. Evidence in
  `docs/discovery/salon-001/verification-ds172.md` (API before/after JSON,
  journal excerpts, test outputs).
- Commit deckstack files (explicit paths only) as "DS-172: fix keys@1-3-2 rot
  (0->90) + matrix rot audit; daemon redeployed". Do NOT push.

## Status: In progress
