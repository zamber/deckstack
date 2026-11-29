# SALON-002 — adapt salon-deck to the DS-112 orientation/position model

Status: **deployed + live verified (DS-140, 2026-11-28 23:00–23:36 CET)**. Depends
on: DS-112 (merged), DS-120 (merged), DS-121 preview webapp (merged). DS-128
(reattachment handling) is implemented on the salon-deck branch
`salon-002-ds112-port` and now running live: `salon-deck.service` executes a pinned
worktree of that branch
(`/var/home/catwars/repos/salon-deck-ports/salon-002-ds112-port`, detached at
63567bb; rollback to master documented in the unit, backup
`salon-deck.service.pre-ds140`). Evidence bundle:
`salon-deck/docs/evidence/ds-140/` (DS-140 ticket
`docs/tickets/2026-11-28-salon-deck-deploy-live.md`).

DS-140 live results: branch tests green at deploy (`tests/run.py` all green,
`unittest discover` 205 OK); service MainPID 2188441 constant since 23:00:02
(**no app restart**) applied 4221 real `deck/device/*` events from the live
`hid:` `--preview` daemon as 4154 one-pass `device pass rev N` bursts, with
`http://127.0.0.1:8766/state.json` `placement.rev` bumping p50 176 ms / max
405 ms after each daemon event (≤ 2 s budget), seeded vertical grid 4×6 from
`/devices` (including the owner's pre-deploy reseat dial 1-2-3 / knobs 4-4);
preview webapp (`ds-preview-link`) updated live over WS with no reload.
Orientation transpose + reseat remap + rev bump were additionally proven on the
same pinned code against the ds-vdev daemon via `ds-vdevctl`
(orientation vertical/horizontal 0.105 s / 0.308 s, `move` reseat remap 34–37 ms
event→rev, replug burst collapsed to one pass). A physical owner tilt/reseat
did not land inside the 35-min watch window (keys/rollers stayed disconnected;
the parallel DS-139 watch also recorded 0 connect episodes) — that camera-oracle
moment stays with SALON-003. Remaining: item 4 below (DS-115 watchdog).

**DS-146 addendum (2026-11-29 ~03:11 CET): per-module screen rotation deployed live.**
Branch `salon-002-ds112-port` commit 199982a (DS-146) is now running in the pinned
worktree (`salon-deck.service` restarted only, MainPID 34463; deckstack.service
untouched): `deck_placement.py` is a line-by-line port of the camera-verified
webapp solver (DS-137 `map_cell`/`map_rot` = (row,5-col) + rot+90, DS-143
`pref` tie-break — it previously used the pre-DS-137 plain transpose), the
assets matrix is synced to the full 135-entry DS-138/DS-143/DS-146 matrix, and
`salon_deck.py` `_screen_degrees(kind)` rotates the **dial screen** by the dial
module's placement rot (+ base tilt) and the **panel** by the keys module's rot.
Live `http://127.0.0.1:8766/state.json` after deploy matches the webapp render and
the webcam: keys@1-3-2 (2,0) rot 0, dial@1-2-3 (0,0) rot 0, knobs@4-4 (0,2)
rot 180, rollers@4-2 (2,3) 4x1 rot 90 fully on the bottom row (previously dial
"no matrix entry", rollers "connector taken / no fit"). Branch tests 209 OK.
Evidence: salon-deck `docs/evidence/ds-146/`; deckstack
`docs/discovery/salon-001/ds146-*`.

## Why

The salon-deck app predates the (slot, orientation) device identity and the
`/devices` position/orientation state. With DS-112 landed, the app must:

1. key its per-module visuals by logical position (not raw USB serial), so a
   reseat/rotation remaps in place without a restart (DS-120 fixed the daemon side;
   the app must stop relying on daemon restarts);
2. react to `deck/device/<serial>/orientation` (flat 6x4 vs vertical 4x6) and
   transpose its layout / rotate screen content accordingly, live;
3. use the `/preview` surface (DS-113) / preview webapp (DS-121) for debugging
   instead of its own probing;
4. drop its SIGKILL-children workaround once DS-115's watchdog is in the installed
   build.

## Acceptance

On the salon deck: rotate the base flat<->upright and the app layout transposes live;
move a module to another connector and its bindings follow the logical position;
no app restart on hotplug. Evidence: session recording + /tmp capture bundle.

## Links

DS-112, DS-120, DS-113, DS-121, SALON-001 (hardware map in docs/discovery/salon-001/).
