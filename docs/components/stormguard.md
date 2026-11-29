# Component: stormguard health watcher (DS-166)

`tools/stormguard.py` — a small stdlib-python user service that watches a running
ds-daemon for event storms and reports them. **Report-only: it never restarts, stops
or reloads any unit** — that is how storms multiply (the DS-163 incident,
2026-11-29 15:27–15:32 system-wide stall, and the earlier deckstack-watchdog lesson).
A human or a policy decides what to do.

## What it samples (every 10 s window)

| Signal | Source | Threshold (per window) |
|---|---|---|
| (a) daemon event rate | control socket `<runtime>/deckstack/daemon.sock`: hello/auth, subscribe `/deck/*`, `/controls`, `/devices`, count `event` lines + `dropped` counts over the window; `get /telemetry` (and `/telemetry/router` when DS-163 lands) for `events_emitted`/`events_shed` | > 100 events/s |
| (b) journal line rate | `journalctl --user -u <unit> --since "<window> seconds ago"` for `deckstack.service`, `ds-antilight.service`, `salon-deck.service` (read-only) | > 600 lines/min per unit |
| (c) system load | `os.getloadavg()` | load1 > 2 × `os.cpu_count()` |

A **storm** is declared when any threshold is exceeded for **2 consecutive windows**.

## What it does on a storm (and only then)

1. Publishes ONE bus event — preferred topic `deck/system/storm-detected`, payload
   `{metrics: {…}, thresholds: {…}}`. The daemon's `deck/system` event list is closed
   (`router/topics.rs` `SYSTEM_EVENTS`), so until the daemon adds `storm-detected`
   there, the watcher falls back to the free-form `app/stormguard/storm-detected`
   (topic resolved once per process, cached). Follow-up: add `"storm-detected"` to
   `SYSTEM_EVENTS` and the preferred topic works as specified.
2. Writes `<runtime>/deckstack/stormguard.json` (0600, atomic tmp+rename) with the
   metrics — **change-detected and interval-capped**: rewritten only when the rounded
   metrics change or at most once per 300 s, never per event/window (the DS-163 hard
   rule: no state-file writes or per-event logging in a loop without change-detection
   + a min-interval).
3. Logs ONE `ALERT …` line to stderr (journald for the user unit) on storm entry,
   repeated at most once per 300 s while the storm persists, plus ONE `storm cleared`
   line when all metrics are back under threshold for 2 windows.

## What it never does

- No `systemctl` calls at all (journalctl reads only). No restarts, no stops.
- No state writes via the daemon API: the only write op ever used is `emit` of the
  alert, and only on a storm transition. Sampling is `hello`/`auth`/`subscribe`/`get`
  only (read scope would suffice; the install token is admin).
- Never crashes on a missing socket / dead daemon: reports `daemon.up=false` and
  exits 0 (`--once`) or keeps running (service mode); sampling errors in a window are
  logged once and the loop continues.
- No hardware access, no `/dev/video*`, no preview HTTP needed.

## CLI

- `stormguard` — run forever (10 s windows), for `ds-stormguard.service`.
- `stormguard --once` — one window, metrics JSON on stdout, **no side effects**
  (no emit, no state write) — safe read-only probe against a live daemon.
- `stormguard --selftest` — offline: fake event/journal/load sources in a temp dir
  assert the 2-consecutive-window rule, single-alert/ single-log behavior,
  stormguard.json writing, recovery, and the daemon-down path. No daemon needed.
- Overrides: `--window`, `--runtime-dir`, `--socket`, `--token-file`, `--state-file`,
  `--units`, `--alert-topic`.

## Files

- `tools/stormguard.py` — the watcher.
- `packaging/systemd/ds-stormguard.service.example` — user unit (report-only,
  `StartLimitIntervalSec`/`StartLimitBurst` so the watcher itself cannot loop;
  `ReadWritePaths=%t/deckstack` for stormguard.json).
- `docs/runbook.md` §17 — operator runbook: thresholds + the storm-detected checklist.
- Existing per-unit brakes stay: `~/.config/systemd/user/*.service.d/10-stormguard.conf`
  (RUST_LOG=info + systemd RateLimit) on deckstack/ds-antilight/salon-deck services.

## Alert payload shape

```json
{"op":"event","topic":"app/stormguard/storm-detected",
 "payload":{"metrics":{"ts":"…","window_s":10,"daemon":{"up":true,"events":1400,
   "dropped":0,"events_per_s":140.0,"telemetry_router":null},
   "journal_lines_per_min":{"deckstack.service":120.0},
   "load":{"load1":25.0,"cpu_count":12,"load_per_cpu":2.08},
   "breaches":[{"metric":"event_rate_per_s","value":140.0,"limit":100.0}],"storm":true},
  "thresholds":{"event_rate_per_s":100.0,"journal_lines_per_min":600.0,
   "load1_per_cpu":2.0,"consecutive_windows":2}}}
```

## Tests / gates

- `python3 -m py_compile tools/stormguard.py`
- `python3 tools/stormguard.py --selftest` → `SELFTEST OK`, exit 0 (11 checks: storm
  entry after exactly 2 consecutive windows, single emit + single ALERT line, no
  repeat within the cap, state file written, cleared transition logged once,
  daemon-down `--once` clean, missing-socket sampler non-fatal).
- Live read-only probe: `python3 tools/stormguard.py --once` against the running
  daemon (see `docs/discovery/salon-001/` for captured runs when deployed).
