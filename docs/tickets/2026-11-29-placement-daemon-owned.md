# Ticket DS-149 — placement as a daemon-owned abstraction

Date: 2026-11-29. Type: feature (core). Status: **Implemented** (2026-11-29, `ae507fd` on main): solver + matrix in `ds-device` (`src/placement.rs`, embedded `assets/placement-matrix.json` kept in sync by `tools/gen_placement_matrix.py --sync-crate/--check`), `/devices` placement fields + `deck/device/<serial>/placement` topic; integration tests in `crates/ds-daemon/tests/placement.rs`; live-deploy verification `docs/discovery/salon-001/verification-ds149-deploy.md`. DS-163 (`b2cac70`) later made the topic change-detected.
Origin: `docs/reviews/2026-11-29-deckstack-vs-hubdeck-architecture.md` §4 (gap 1: the
placement solver exists in three per-consumer copies — `tools/placement_solver.py`, the
JS port in `clients/preview-web/app.js`, `deck_placement.py` in salon-deck — and they
have already diverged, DS-124/129). The daemon must solve placement once and expose it.

## Scope

Move placement solving into crate **ds-device** and publish the solved placement through
`/devices` + a new bus topic, so consumers stop running their own solvers.

## Normative API shape (implement exactly this)

1. **Solver in the crate**: new module `crates/ds-device/src/placement.rs`.
   - The matrix is embedded from `crates/ds-device/assets/placement-matrix.json` — a
     generated copy of `docs/discovery/salon-001/placement-matrix.json`. Extend
     `tools/gen_placement_matrix.py` with a `--sync-crate` mode that writes the crate
     asset, and make `--check` fail when the two drift.
   - Port the solver from `tools/placement_solver.py` with connector-cell semantics:
     a matrix entry's `(col,row)` is the module's **outward connector cell**; the
     top-left cell is derived per kind footprint + `rot`. Footprints: keys 4x3, knobs
     2x2, dial 2x2, rollers 1x4, faders 2x4. Rules: >= 1 cell must be on the base slab;
     no overlaps; greedy largest-first with the same deterministic tie-breaks as
     `tools/placement_solver.py`. The ported solver must agree with
     `tools/placement_solver.py` on the full matrix (add a cross-check test that runs
     both over the generated matrix / random device sets, or a golden test over the
     matrix).
2. **Base orientation**: from the tilt switch. `horizontal` -> grid 6 cols x 4 rows.
   `vertical` -> transpose `(c,r) -> (r, 5-c)`, `rot -> (rot+90) % 360`, grid 4x6
   (DS-137 camera-verified).
3. **`/devices` entries gain** (per serial):
   `"placement": {"col": int, "row": int, "rot": 0|90|180|270, "grid": {"cols": int, "rows": int}, "base": "horizontal"|"vertical"} | null`
   — `null` when unplaceable or disconnected; add `"placement_reason": string` when
   null and the reason is known (e.g. `"disconnected"`, `"no matrix entry"`, `"no fit"`).
4. **New bus topic** `deck/device/<serial>/placement` with payload
   `{"kind","slot","placement": {…}|null,"reason"?}` emitted on `connected`, `moved`,
   and base `orientation` change (orientation re-solves every module).
5. **Preview passthrough**: `/preview/api/state` passes `/devices` through unchanged;
   the preview hello already advertises `/devices` and `/deck/device/*`, so the new
   topic is covered with no preview change beyond the passthrough test.
6. **rot semantics**: CCW-positive degrees; SVG consumers use `rotate(-rot)`. The
   platform streams each screen's raw frame **unrotated**; the **consumer** rotates per
   `placement.rot` (document this split in `docs/contracts/placement.md`).

## Task

1. `crates/ds-device/src/placement.rs`: matrix embed (include_str!/include_bytes! of the
   asset), solver port, orientation transpose, unit tests (footprints, connector-cell
   derivation per rot, overlap/slab rules, vertical transpose, agreement with
   `tools/placement_solver.py` golden set).
2. `tools/gen_placement_matrix.py`: `--sync-crate` writes
   `crates/ds-device/assets/placement-matrix.json`; `--check` compares and fails on
   drift; run `python3 tools/test_placement_solver.py`.
3. `crates/ds-daemon`: on `connected` / `moved` / orientation change, solve placement for
   every connected module and (a) upsert `placement`/`placement_reason` into the
   `/devices/<serial>` registry entry, (b) publish `deck/device/<serial>/placement`.
   Disconnected/unplaceable -> `placement: null` + reason.
4. Contracts + schemas: `schemas/state.json` `$defs.device` gains `placement` /
   `placement_reason`; `docs/contracts/placement.md` documents the new fields + topic
   (payload table next to the existing `connected`/`moved` rows) + the rot semantics
   and the raw-frame/consumer-rotation split; `docs/contracts/preview.md` notes the
   passthrough.
5. Tests: `cargo test -p ds-device -p ds-daemon` green; vdev replay
   (`clients/preview-web/tests/e2e_vdev.py --vdev-only`, vdev port 39955) still green
   and now also asserting `/devices/*/placement` appears on connect/move/orientation
   (vdev `orientation` ctl op) and flips to null on `replug`. Read-only live check
   allowed; never restart the live daemon.

## Acceptance criteria

- `/devices/<serial>.placement` matches `tools/placement_solver.py` (full matrix,
  connector semantics, both orientations) for every device set exercised on the vdev
  (moves, replug, orientation flip) and on a read-only live pass.
- `deck/device/<serial>/placement` WS events fire on connected/moved/orientation with
  the payload shape above; `/preview/api/state` shows the same placement.
- `--check` fails when the crate asset drifts from the generated matrix; `--sync-crate`
  restores it.
- `cargo fmt --check`, `cargo clippy -p ds-device -p ds-daemon -- -D warnings`,
  `cargo test -p ds-device -p ds-daemon`, `python3 tools/test_placement_solver.py`,
  `e2e_vdev.py --vdev-only` all green.

## File ownership (avoid parallel-agent conflicts)

- `crates/ds-device/src/placement.rs`, `crates/ds-device/assets/placement-matrix.json`,
  `crates/ds-device/src/lib.rs` (module registration only), `crates/ds-device/Cargo.toml`
  (only if a dependency is strictly needed).
- `crates/ds-daemon/src/device.rs` (registrar + placement publish), any
  `crates/ds-daemon/src/preview.rs` passthrough test.
- `docs/contracts/placement.md`, `docs/contracts/preview.md`, `schemas/state.json`,
  `schemas/preview.json` (only if the hello note needs the new topic listed).
- `tools/gen_placement_matrix.py` (+ its test if one exists).
- **Not owned here**: `clients/preview-web/**`, `tools/placement_solver.py` (kept as the
  golden reference), salon-deck — consumer-side solver deletion is DS-150 / a separate
  webapp ticket that depends on this one.

## Links

Review `docs/reviews/2026-11-29-deckstack-vs-hubdeck-architecture.md` §4; DS-112/DS-133
(`docs/contracts/placement.md`), DS-134 (rescan/reconnect), DS-137 (vertical, camera),
DS-138 (matrix generator), DS-124/DS-129 (python-vs-JS solver divergence),
`tools/placement_solver.py`, `docs/discovery/salon-001/placement-matrix.json`.
