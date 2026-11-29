# Ticket DS-166 — stormguard health watcher (tools/stormguard.py + unit + runbook)

Date: 2026-11-29. Type: observability/robustness (incident follow-up). Status: **Implemented** (2026-11-29, `6868212` + `4287a5b` on main): `tools/stormguard.py` health watcher (event/journal/load rate, `deck/system/storm-detected` alerts, never restarts) + systemd unit live.

## Incident summary (2026-11-29 15:27–15:32, system-wide stall; 2nd occurrence)

salon rewrote `ambilight.json` ~2/s → `ds-antilight` watcher re-fired → DEBUG flood
(~850 lines/min) → journald storm; load 5.4, kwin/libinput/steam/discord starved.
Nothing detected or alerted in time. Live state: deckstack.service RUNNING;
ds-antilight.service + salon-deck.service STOPPED; deckstack-watchdog.timer DISABLED;
rate-limit drop-ins `~/.config/systemd/user/*.service.d/10-stormguard.conf` present.

## Scope

A small health watcher that detects event/journal rate spikes and alerts through the
daemon — **never restarts anything during a storm**.

## Task

1. `tools/stormguard.py` (stdlib only, like the other tools): sample per-unit journal
   rates (`journalctl --user -t <unit> --since …` line counts), the daemon's
   `/telemetry/router/*` drops and event rates via `ds get /telemetry`, and load;
   evaluate rules (journal lines/min per unit, router dropped counter delta, event
   topic rates) against thresholds; on breach publish/emit the bus topic
   **`deck/system/storm-detected`** with a JSON payload
   `{unit, metric, value, threshold, window_s}` via `ds emit` (or the socket), and log
   one line per detection window (rate-limited itself — min interval between alerts
   per unit, e.g. 60 s).
2. systemd user unit `stormguard.service` (oneshot timer `stormguard.timer`, e.g.
   every 30 s) running the tool; **the unit must never restart a unit under storm** —
   its only actions are: emit the alert topic + write its own state under
   `/telemetry`-style non-durable app state + log. Add `RateLimit*` to the unit and
   fold the existing `10-stormguard.conf` drop-ins into packaging (do not remove the
   live drop-ins).
3. Runbook `docs/runbooks/event-storm.md` (or a section in the tool's README if
   `docs/runbooks/` doesn't exist — check): what storm-detected means, how to read
   journal rates, the safe response procedure (stop the *writer* side first, never
   restart the daemon mid-storm, never restart during a storm — only after rates are
   flat for 5 min), escalation, and the DS-163..165 fix references.
4. vdev test: synthetic topic-rate spike via repeated `ds emit` → stormguard detects
   and emits `deck/system/storm-detected`; idle → no alerts.

## Acceptance criteria

- Idle journal rate for stormguard.service itself < 5 lines/min; alerting is
  rate-limited (≤ 1 alert/unit/60 s); verified live read-only (deckstack.service
  untouched, never restarted — especially not during a storm).
- Detection works on own vdev: forced router/event spike → `deck/system/storm-detected`
  observed on the bus; idle 5 min → zero alerts.
- Gates: `python3 -m py_compile tools/stormguard.py`, unit file parses
  (`systemd-analyze verify`), docs render; cargo gates unaffected (no Rust change) but
  run `cargo test --workspace` if any crate file is touched (it should not be).
- No hardware / /dev/video*; shared demo socket read-only.

## File ownership (avoid parallel-agent conflicts)

- `tools/stormguard.py` (new), `tools/test_stormguard.py` if added, the
  `stormguard.service`/`stormguard.timer` unit files (packaging copies under
  `packaging/` or `bins/` as house style dictates — check how other units are stored),
  the runbook file, and the `deck/system/storm-detected` topic registration only if a
  router allow-list needs it (check `docs/contracts/actions.md` first; prefer no
  router change — `ds emit` on an existing pattern).
- **Not owned here**: `crates/**` (DS-163/DS-165), salon worktree (DS-164),
  `docs/agents.md`, existing units incl. the `10-stormguard.conf` drop-ins.

## Links

Incident 2026-11-29 15:27–15:32; DS-163 (daemon guards), DS-164 (salon debounce),
DS-165 (ds-antilight proofing), `docs/10-architecture.md`, `docs/contracts/actions.md`
(emit/topics), `docs/contracts/state.md` §0 (`/telemetry`).
