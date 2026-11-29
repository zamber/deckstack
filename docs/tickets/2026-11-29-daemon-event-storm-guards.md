# Ticket DS-163 — daemon event-storm guards

Date: 2026-11-29. Type: robustness (incident follow-up). Status: **Implemented** (2026-11-29, `b2cac70` on main + live deploy): republish-on-change-only placement/orientation events, router event-rate shed (>200 events/s sustained 5 s, state events never shed), rescan flap damping, `/telemetry/router`; live verification `docs/discovery/salon-001/verification-ds163.md` (60 s idle: 0 deck events, rev delta 0, 0 journal lines/min).

## Incident summary (2026-11-29 15:27–15:32, system-wide stall; 2nd occurrence)

salon-deck rewrote `ambilight.json` on every device pass (~2/s) → the `ds-antilight`
watcher re-fired on every rewrite → DEBUG log flood (~850 lines/min) → journald storm;
load 5.4, kwin/libinput/steam/discord starved. The daemon side contributed the trigger
volume: derived events (`placement`, `orientation`) were republished even when nothing
changed, and a flapping rescan could re-emit bursts. Live state after the incident:
deckstack.service RUNNING, ds-antilight.service + salon-deck.service STOPPED,
deckstack-watchdog.timer DISABLED; rate-limit drop-ins
`~/.config/systemd/user/*.service.d/10-stormguard.conf` (RUST_LOG=info + RateLimit*)
exist and must not be removed.

## Scope

Router/device-task event storm guards in the daemon:

1. **Router event-rate shed**: per-subscriber and per-topic publish rate caps in the
   router (drop + count in `/telemetry/router/*` when a topic exceeds its cap, e.g.
   50 events/s/topic, bursts allowed to 2x); shedding must never block publishers
   (bounded queues already) and must be counted, not silent.
2. **Derived events republished only on actual change**: `placement` and
   `orientation` events (and any derived republish) fire only when the derived value
   actually changed (compare before publish; the orientation heartbeat from the tilt
   switch currently republishes ~2/s — gate it on change, keep a slow ≤ 1/30 s
   liveness republish at most).
3. **Rescan flap damping**: the DS-134 deck-set rescan triggers a reconnect on diff;
   add flap damping — require the diff to persist for 2 consecutive rescan ticks (or
   ~2 s) before reconnecting, and rate-limit reconnects (min interval, counted in
   `/telemetry`), so a bouncing connector cannot cause a reconnect storm. The
   ≤ 2 s pop-in budget (DS-134/DS-139) must still hold for a genuine single reseat
   (one tick detect → reconnect within budget after damping: budget becomes
   ~2 s damping + open/handshake; verify against DS-139's 1.43 s live measurement and
   adjust the persistence window so a genuine reseat stays ≤ 2 s end to end, e.g.
   persist-on-2nd-tick within the same 1 s cadence).

## Acceptance criteria

- Idle journal rate for ds-daemon < 5 lines/min after the fix, verified live
  (read-only: `journalctl --user -t ds-daemon --since "-10 min" | wc -l`) while the
  tilt switch heartbeats — i.e. orientation republish is change-gated.
- Synthetic storm test on own vdev: inject a flapping deck (replug loop) → reconnect
  count rate-limited, `/telemetry/router/*` drops counted, daemon p50 control latency
  unchanged (router shed is non-blocking), no journal flood.
- DS-139/DS-134 regression: genuine single reseat still registers ≤ 2 s end to end
  (vdev `replug` e2e + live read-only watch), `cargo test -p ds-daemon` green incl. the
  reconnect tests.
- Gates: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`.
- Never restart deckstack.service for this work; vdev-only testing (own ds-vdev from
  main; shared /tmp/ds121-demo read-only); no hardware / /dev/video*.

## File ownership (avoid parallel-agent conflicts)

- `crates/ds-daemon/src/device.rs`, `crates/ds-daemon/src/device_task.rs`,
  `crates/ds-daemon/src/router/**`, `/telemetry` doc note in
  `docs/contracts/state.md` §0 only if the new counters need documenting.
- **Not owned here**: `crates/ds-antilight`/`ds-antilight` crate (DS-165), salon worktree
  (DS-164), `tools/stormguard.py` (DS-166), `docs/agents.md`, systemd units.

## Links

Incident 2026-11-29 15:27–15:32 (log-flood storm, load 5.4); DS-134/DS-139 (rescan +
≤ 2 s pop-in), DS-149 (placement events), DS-112 (device topics),
`docs/10-architecture.md` §3 (event flow), `docs/contracts/actions.md` §1/§2 (topics).
