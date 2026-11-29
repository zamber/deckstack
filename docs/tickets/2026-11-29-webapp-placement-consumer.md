# Ticket DS-156 — preview webapp consumes daemon placement (DS-149) with embedded-solver fallback

Date: 2026-11-29. Type: feature (client). Status: **Superseded** — landed as DS-156
(`16699be`) with the embedded-solver fallback; the fallback is now deleted by **DS-158**
(alpha break: no backwards compat — the webapp requires daemon placement from DS-149
and shows an error state if absent).

## Scope

`clients/preview-web/**` should read `/devices[*].placement` +
`deck/device/<serial>/placement` from the daemon and only fall back to the embedded
matrix solver (`placement-matrix.json` fetch + the in-page JS solver, DS-122/DS-148)
when the daemon does not provide placement (old daemon). Long-term the JS solver gets
deleted (DS-149 makes it redundant).

## Task

1. In `clients/preview-web/app.js`: on snapshot/events, for each `/devices/<serial>`
   entry prefer `entry.placement` (`{col,row,rot,grid,base}`) over solving locally;
   subscribe to `deck/device/<serial>/placement` (already covered by the `/deck`
   subscription) and re-render on it; when `placement` is present the local matrix
   fetch/solve is skipped for that device (keep the fetch only as fallback — skip it
   entirely if every device carries placement).
2. Fallback detection: if the first snapshot has no `placement` field on any
   `/devices` entry (old daemon), use the current embedded-matrix solver path
   unchanged (feature-flag the branch so the fallback is testable).
3. Strip ("not on deck") reasons come from `placement_reason` when present
   (`disconnected` / `no matrix entry` / `no fit`), else the current local reasons.
4. rot rendering stays consumer-side: `rotate(-rot)` (CCW-positive), per the DS-149
   contract; base orientation transposes the grid per `placement.grid`/`base`.
5. Tests: `clients/preview-web/tests/e2e_vdev.py` extended (or a sibling test) to run
   against a vdev daemon WITH placement (DS-149 build) asserting DOM == daemon
   placement, and against a fallback fixture (no placement fields) asserting DOM ==
   embedded solver; both green. `node --check app.js`.

## Acceptance criteria

- With a DS-149 daemon on the vdev (own `ds-vdev` instance; shared demo socket
  read-only): DOM placements == `/devices[*].placement` exactly on baseline, moves,
  `replug`, and `orientation` flip; zero local solving on that path (assert the
  matrix fetch is not needed / solver not invoked — e.g. a counter hook).
- With placement fields absent: DOM == current embedded solver (regression: existing
  `e2e_vdev.py` expectations unchanged).
- `placement: null` + `placement_reason` renders in the strip with that reason.
- Gates: `node --check clients/preview-web/app.js`,
  `python3 clients/preview-web/tests/e2e_vdev.py --vdev-only`, `cargo test -p ds-daemon`
  untouched-green (no daemon changes in this ticket).
- Never restart the live daemon; live deck read-only if used at all.

## File ownership (avoid parallel-agent conflicts)

- `clients/preview-web/**` only (app.js, index.html, placement-matrix.json if the
  fallback needs it, tests/e2e_vdev.py extension).
- **Not owned here**: `crates/**` (DS-149/DS-154/DS-155), `docs/**`, `tools/*.py`,
  salon-deck worktree (DS-150). The JS solver deletion is a later ticket after DS-149
  deploy, not this one.

## Links

DS-149 (daemon placement API + contract), DS-133/DS-112 (`docs/contracts/placement.md`),
DS-122/DS-124/DS-129/DS-136/DS-148 (webapp solver history, e2e harness),
`docs/contracts/consumers.md` (DS-152) — the webapp becomes the reference consumer.
