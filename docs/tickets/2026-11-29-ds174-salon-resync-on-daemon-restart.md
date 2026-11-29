# Ticket DS-174 — salon-deck shows stale placement after a daemon restart (no /devices resync on watch reconnect)

Date: 2026-11-29. Type: bug fix in the salon-deck consumer (worktree
`salon-002-ds112-port`). Ownership: salon worktree `salon_deck.py` (watcher +
resync path) + tests; no daemon changes (the daemon already re-solves and
publishes placement on startup).

## Symptom / evidence (DS-172 verification, 2026-11-29 20:26)

After `deckstack.service` restart, the daemon re-solved `keys@1-3-2` to
(3,0) rot 90 and emitted startup events, but salon's `ds watch` subprocesses
reconnect without state replay and the "daemon restarted, resyncing" path
(`state_step` pid change → `Deck.resync()`) does not re-GET `/devices`
(`placement.preview.enabled=false`), so `:8766/state.json` still showed
(2,0) rot 0 rev 9 while the daemon was at rot 90 rev 24467.

## Fix

On daemon reconnect / watch restart (the "resyncing" path in `salon_deck.py`),
always re-GET `/devices` and re-apply placement through the normal pooled
device-event path (`DeviceEventPool` → `_apply_device_events`), so a daemon
restart converges salon to the daemon placement within ~1 s. Also restart a
dead watch subprocess with exponential backoff and resync on each reconnect.
Storm rules (DS-163/164): resync at most once per reconnect event (coalesced
across the 5 watchers), no per-event logging.

## Acceptance criteria

- Fake-daemon test: watch connection dropped mid-test, different `/devices`
  replayed on reconnect → salon state converges to the new placement; unit
  test for the backoff; coalescing test (one /devices GET per reconnect burst).
- `unittest discover` + `tests/run.py` green in the worktree.
- Live: `systemctl --user restart salon-deck.service` only; verify read-only
  that `8766/state.json` placement == daemon `/preview/api/state` placement.
- Evidence in the worktree `docs/evidence/ds-174/`.

## Status: In progress
