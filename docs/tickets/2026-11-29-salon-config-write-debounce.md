# Ticket DS-164 — salon-deck config-write debounce

Date: 2026-11-29. Type: robustness (incident follow-up). Status: **Implemented** (2026-11-29, `899c084` on salon-deck branch `salon-002-ds112-port`): hash-gated + debounced `amblight.json` writes, change-only logging, rate-limited units; live idle-rate verification recorded in the commit.

## Incident summary (2026-11-29 15:27–15:32, system-wide stall; 2nd occurrence)

salon-deck rewrote `ambilight.json` on every device pass (~2/s) → the `ds-antilight`
watcher re-fired on every rewrite → DEBUG log flood (~850 lines/min) → journald storm;
load 5.4, kwin/libinput/steam/discord starved. The write side was the root trigger:
no change detection, no min-interval. Live state after the incident: salon-deck.service
and ds-antilight.service STOPPED, deckstack.service RUNNING (untouched).

## Scope

Config-write debounce in the salon-deck worktree
(`repos/salon-deck-ports/salon-002-ds112-port`, branch `salon-002-ds112-port`).

## Task

1. Every write of `ambilight.json` (and any other config/state file the app writes):
   - **hash-compare** — serialize the new config, sha256 it, compare with the current
     file's hash; if identical, skip the write entirely (count in app stats);
   - **min-interval debounce** — even when changed, write at most once per N seconds
     (default 1 s; coalesce pending changes and write the latest);
   - writes stay atomic (temp + rename) as today.
2. **No per-event logging**: nothing in an event/device-pass handler logs per event;
   state transitions log once on actual change at INFO max (DEBUG behind a flag,
   default off).
3. Add a self-check: run the device pass loop against the vdev for 60 s with a
   changing value and with a static value; assert file mtime/hash changes ≤ 1/s
   (changing) and 0 writes (static), and log line count stays flat.

## Acceptance criteria

- Idle journal rate for salon-deck.service < 5 lines/min after the fix, verified live
  (unit restarted for the verify, then left in its agreed state).
- 60 s vdev soak: 0 config writes when content unchanged; ≤ 1 write/s when changing;
  hash-compare demonstrably skips identical content.
- No watcher feedback loop: ds-antilight sees ≤ 1 fs event/s per actual change
  (fixed-point: our write must not re-trigger our own pass — check the app's own
  watcher too).
- Worktree tests green; evidence under the worktree docs/evidence (prefix ds164-).
- deckstack.service never touched; vdev-only; no hardware / /dev/video*.

## File ownership (avoid parallel-agent conflicts)

- `repos/salon-deck-ports/salon-002-ds112-port/**` only (salon worktree).
- **Not owned here**: anything under `repos/deckstack` except reading contracts,
  `crates/ds-antilight` (DS-165), `tools/stormguard.py` (DS-166), systemd units
  (DS-160 owns packaging).

## Links

Incident 2026-11-29 15:27–15:32; DS-163 (daemon-side guards), DS-165 (watcher side),
DS-166 (stormguard watcher/runbook), DS-128 (event pooling), DS-160 (deploy).
