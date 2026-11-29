# DS-172 verification — keys@1-3-2 rot fix (0 -> 90) + matrix rot audit + daemon redeploy

Ticket: `docs/tickets/2026-11-29-ds172-matrix-rot-audit.md` (committed first as
`02e6a1a`). Date: 2026-11-29 ~20:30 CET. All hardware access read-only (API + logs
only; no reseats).

## 1. Matrix entries changed (audit of all 135 entries)

Audit method (no camera): DS-143 invariant as checked by `validate_matrix.py` /
`gen_placement_matrix.py --check`, verified reference entries, owner ground truth
keys@1-3-2 = rot 90, cross-slot arithmetic (same connector + same kind => same
rotation family; slot 1-4-3 is the top-right r90 port, `knobs@1-4-3` = 90;
`keys@1-3-4` bottom-right r90 port = 90 verified).

Result — exactly **2 entries** changed (regeneration diff vs HEAD):

| entry | before | after |
|---|---|---|
| `keys@1-3-2` (cell 5,0) | rot 0, confidence `derived` | **rot 90**, confidence `verified`, `source` = DS-172 owner GT |
| `keys@1-4-3` (cell 5,0) | rot 0, confidence `derived-arithmetic` | **rot 90**, confidence `derived-arithmetic`, `source` = DS-172 cross-slot |

All other 133 entries unchanged (0 DS-143 invariant violations before and after;
`gen --check` PASS, idempotent across two runs; salon + crate copies byte-identical).
Generator: `OWNER_ROT_PINS` + `PINNED_CELLS` in `tools/gen_placement_matrix.py`
(pins are final authority after re-derivation; pinned cells treated as ambiguous
by `outward_corners` because at top-row cells the indicator can sit at the cell's
center-facing corner — the DS-143 horizontal-edge reading was taken under the
mirrored camera; pins are excluded from `rot_family` so rebuilds stay idempotent
and don't leak rot 90 into other kinds at slot 1-3-2).

## 2. Stale-salon hypothesis — disproved for the reseat (19:53–19:55), but salon IS stale after a daemon restart

- Reseat window 19:53–19:55 (the reported symptom): salon journal shows only
  daemon-sourced passes (`device pass rev … placement backend daemon`, 6 passes,
  see journal excerpt below); at ~20:05 salon `:8766/state.json` showed keys@1-3-2
  = `(2,0) rot 0` `source=event`, **identical** to the daemon's rev-24464 placement.
  Salon has no local solver since DS-160 (alpha), so the wrong rot cannot originate
  salon-side. **Disproved.**
- After the DS-172 daemon redeploy (restart 20:26:43), the daemon re-solved
  keys@1-3-2 to `(3,0) rot 90` (rev 24467) and emitted its startup events before
  salon's `ds watch` subprocesses reconnected; `ds watch` does not replay current
  state on subscribe, and salon's "daemon restarted, resyncing the deck" path only
  re-pushes panel/LED frames (it re-GETs `/devices` only inside a connected-event
  batch; `placement.preview.enabled=false`). So salon `:8766/state.json` still shows
  the old `(2,0) rot 0` (rev 9) — **a salon-side gap after daemon restarts, reported
  here, ownership = salon worktree** (the reseat-time staleness itself is disproved).

## 3. API before/after (read-only `GET /preview/api/state`, Bearer token)

- before (rev 24464, port 35657):
  `keys MHKD15AA431251602831 slot 1-3-2 placement {"col":2,"row":0,"rot":0,"grid":{"cols":6,"rows":4},"base":"horizontal"}`
- after redeploy (rev 24467, port 37359):
  `keys MHKD15AA431251602831 slot 1-3-2 placement {"col":3,"row":0,"rot":90,"grid":{"cols":6,"rows":4},"base":"horizontal"}`
  — col/row recomputed (2,0)->(3,0), rot 0->90, as predicted by the solver with the
  pinned matrix (keys@1-3-2 alone solves to (3,0) rot 90, portrait 3x4 footprint
  (3..5, 0..3)). dial (0,0,0), knobs (0,2,180), rollers@1-3-3 unplaced: unchanged.
- Full JSON: captured at verification time (`/preview/api/state` before/after dumps).

## 4. Deploy

- `cargo build --release -p ds-daemon` (repo main) -> installed over
  `~/Applications/deckstack-0.1.0/bin/ds-daemon` (via rename; text-file-busy);
  previous binary backed up as `ds-daemon.pre-ds172-20261129`.
- `systemctl --user restart deckstack.service` ONLY (salon-deck.service and
  ds-antilight.service NOT restarted; all three active after).
- Daemon startup journal: `connected to hid:: 5 module(s) handshaken […]`,
  `listening on /run/user/1000/deckstack/daemon.sock (rev=24466 …)`.
- Preview webapp: `python3 tools/preview_link.py` ->
  `http://127.0.0.1:8080/?token=…&port=37359` (webapp reads `/preview/api/state`
  directly since DS-158, so it shows rot 90 immediately).

## 5. Gates (all green)

- `python3 tools/gen_placement_matrix.py --check` -> cross-check PASS + sync check
  PASS (rc 0); idempotent (two consecutive runs byte-identical).
- `python3 docs/discovery/salon-001/validate_matrix.py` -> PASS, 135/135 entries
  satisfy the corner-indicator invariant.
- `python3 tools/test_placement_solver.py` -> **9995 checks, 0 failures** (incl. new
  DS-172 regression: `matrix["keys@1-3-2"]["rot"] == 90`, `(rot-90)%360 == 0`, and
  keys@1-3-2 solves to (3,0) rot 90; DS-146 rollers@4-2 -> (2,3,90) still holds).
- `cargo test -p ds-device` -> 93 + 3 + 1 passed, 0 failed (embedded matrix asset).

## 6. Journal excerpts

salon-deck 19:53:37–19:54:04 (reseat window; daemon-sourced passes only):
```
2026-11-29T19:53:37 device pass rev 2: 4 event(s) from 4 serial(s), orientation vertical, grid 4x6, placement backend daemon
2026-11-29T19:53:39 device pass rev 3: 4 event(s) from 4 serial(s), orientation horizontal, grid 6x4, placement backend daemon
2026-11-29T19:53:50 device pass rev 4: 10 event(s) from 5 serial(s), …
2026-11-29T19:54:04 device pass rev 9: 9 event(s) from 5 serial(s), orientation horizontal, grid 6x4, placement backend daemon
```
salon-deck after the daemon restart (staleness finding):
```
2026-11-29T20:26:43 meta: ds get /meta: {"error":{"code":"E_UNREACHABLE", …}}
2026-11-29T20:26:48 daemon restarted, resyncing the deck
(no device pass lines afterwards — no events replayed by ds watch on subscribe)
```
