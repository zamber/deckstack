# Ticket DS-158 — delete consumer-side placement solvers (daemon-only, ALPHA break)

Date: 2026-11-29. Type: breaking cleanup. Status: **Implemented** (2026-11-29, `3293514` on main; conformance `d0f96bc`): consumer-side solvers deleted, webapp requires daemon placement (ALPHA break); salon-deck side deleted in DS-160 (`728500d`, salon-deck `salon-002-ds112-port`).
**ALPHA: no backwards compatibility.** DS-149 is deployed and live-verified
(`c175c3f`, hid: placement API), so every consumer-side solver is now dead weight and
a divergence risk (DS-124/129). Delete the fallbacks entirely — do NOT keep
"old daemon" code paths. Breaking change authorized.

## Scope

Placement is solved only by the daemon (`crates/ds-device/src/placement.rs`, exposed
via `/devices[*].placement` + `deck/device/<serial>/placement`). Consumers MUST use it.

## Task

1. **clients/preview-web**: delete the embedded matrix copy
   (`clients/preview-web/placement-matrix.json` + the fetch in `app.js`) and the in-page
   JS solver; the app **requires** daemon placement on every `/devices` entry — if
   absent (field missing on the snapshot), render a clear error state in the deck pane
   ("daemon provides no placement — upgrade ds-daemon (DS-149)") instead of silently
   falling back. Strip reasons come from `placement_reason`.
2. **salon-deck**: delete `deck_placement.py`'s local solver in the
   `repos/salon-deck-ports/salon-002-ds112-port` worktree; the map reads daemon
   placement only (deploy wiring is DS-160).
3. **tools/placement_solver.py stays** — golden test oracle only (the DS-149 cross-check
   and `tools/test_placement_solver.py` keep running against it); add a header note
   that it is test-only, not a consumer.

## Acceptance criteria

- `clients/preview-web`: no matrix fetch, no JS solver in the bundle
  (`grep -R "placement-matrix\|solve" clients/preview-web` clean); with a DS-149 vdev
  the DOM == `/devices[*].placement` on baseline/moves/replug/orientation; with a
  placement-less state the error state renders. Gates: `node --check app.js`,
  `python3 clients/preview-web/tests/e2e_vdev.py --vdev-only` (now runs **only**
  against the DS-149 vdev), cargo tests untouched.
- salon-deck worktree: `deck_placement.py` solver deleted, no imports of it remain;
  worktree tests green.
- `python3 tools/test_placement_solver.py` and
  `python3 tools/gen_placement_matrix.py --check` still green (oracle role).
- vdev-only testing (own `ds-vdev` from main; shared demo socket read-only); never
  restart deckstack.service; no hardware / /dev/video* access.

## File ownership (avoid parallel-agent conflicts)

- `clients/preview-web/**` (solver + matrix deletion, error state, tests).
- `repos/salon-deck-ports/salon-002-ds112-port/deck_placement.py` + its importers in
  that worktree (deploy of the split is DS-160 — coordinate, do not duplicate).
- `tools/placement_solver.py` header note only (file stays).
- **Not owned here**: `crates/**`, `docs/**` (except none), other salon-deck worktree
  files, systemd units (DS-160).

## Links

DS-149 (daemon placement, deployed), DS-156 (superseded by this ticket — its
embedded-solver fallback is deleted here), DS-133/DS-112 placement contract,
`docs/contracts/consumers.md`, DS-124/DS-129 (solver divergence incidents),
`docs/reviews/2026-11-29-deckstack-vs-hubdeck-architecture.md` §4 gap 1.
