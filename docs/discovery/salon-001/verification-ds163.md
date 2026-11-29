# DS-163 verification — daemon storm guards, live deploy 2026-11-29

Incident 2026-11-29 15:27-15:32: base-orientation rescan republished
`deck/device/<serial>/placement` every few seconds while idle; 120-240 journal
lines/min during flaps; rev jumped 13x in one second during a device flap.

## Changes

1. **Republish-on-change-only** (`crates/ds-daemon/src/device.rs`, registrar sink):
   `RegistryState.last_emitted: Mutex<HashMap<String, Value>>` — a
   `deck/device/<serial>/placement` event is emitted only when the payload
   (`kind`/`slot`/`placement`/`reason`) differs from the last one emitted for that
   serial. Entry mutations and deck-wide orientation updates are change-detected too
   (duplicate events neither dirty the entry nor bump `rev`).
2. **Orientation input dedup** (`crates/ds-daemon/src/router/mod.rs`, `InputDecoder`):
   the tilt switch heartbeats ~2 orientation reports/s on hardware; a report repeating
   the last decoded orientation now produces **no** bus event (fresh decoder after a
   reconnect still emits the first report, so consumers recover orientation state).
3. **Per-input log dedup** (`device.rs` run loop): the per-input `info` line is logged
   only when the input produced ≥1 bus event or changed the orientation — the
   orientation heartbeat no longer logs.
4. **Router event-rate guard** (`crates/ds-daemon/src/router/bus.rs`): sliding-window
   rate over 10 s; > 200 events/s sustained 5 s ⇒ non-critical `deck/*` topic events
   are shed (state-path events carrying `rev` are never shed); one log per storm
   window, counters in `/telemetry/router`.
5. **Rescan flap damping** (`device.rs`): per-serial flap tracking (disconnect→connect
   within 10 s); rescan interval backs off from 2 s exponentially to a 10 s cap while
   flapping; one log per flap episode.
6. **Telemetry**: `/telemetry/router` =
   `{"events_emitted","events_shed","storm_windows","samples","storm_active","sampled_at"}`
   (non-durable, 1 Hz sampler, no rev; `schemas/state.json` `telemetry.router` def,
   `ds-state` path validation arm).

## Deploy

- `cargo build --release -p ds-daemon` from main.
- Backup: `/home/catwars/Applications/deckstack-0.1.0/bin/ds-daemon.pre-ds163-20261129`.
- Install: `cp target/release/ds-daemon …/bin/ds-daemon.new && mv …/ds-daemon.new …/ds-daemon`.
- `systemctl --user restart deckstack.service` (consumers stopped; service active after
  restart, pid 1090399, started 16:34:40 and re-verified after the final binary).

## Live measurements (idle deck, no hardware change, 2026-11-29 ~16:35-16:40)

| metric | before DS-163 (incident) | after DS-163 |
|---|---|---|
| `deck/device/*` bus events / 60 s idle | 143 orientation + placement republishes (≈2.4/s) | **0** |
| `deck/device/<serial>/placement` events / 60 s idle | republished every few seconds | **0** |
| rev delta over 60 s idle | jumped 13x in 1 s during a flap | **0** (24194 → 24194) |
| journal lines / min idle | 120-240 during flaps; 124/min from orientation heartbeat logs | **0** in the last 60 s (`journalctl --since "60 seconds ago"` → no entries) |
| `/telemetry/router` | absent | `{"events_emitted":18,"events_shed":0,"storm_windows":0,"samples":72,"storm_active":false}` |

`/preview/api/state` after deploy: 5 devices, placement intact
(base `null`/`base`; dial (0,0,90), knobs (0,2,180), keys (2,0,0), rollers (2,3,90),
all `grid {6,4}` `base horizontal`), rev 24194 stable.

## Tests

- `cargo test -p ds-daemon`: 240 lib + 5 `tests/placement.rs` integration + others, all
  green. New: `ds163_storm_guard_sheds_deck_topic_events_but_never_state_events`,
  `ds163_storm_guard_defaults_match_the_contract`,
  `ds163_flap_tracker_backs_off_exponentially_and_resets_after_the_window`,
  `ds163_duplicate_orientation_heartbeat_produces_no_event`,
  `ds163_idle_deck_emits_zero_placement_events_and_stable_rev` (vdev integration:
  duplicate `connected`/`orientation` IPC re-emits ⇒ zero placement events, rev
  unchanged, `/telemetry/router` present with `events_shed=0`).
- `cargo clippy -p ds-daemon -p ds-state --all-targets -- -D warnings`: clean.
  `cargo fmt --all --check`: clean for all touched files.
- `sh tests/fixtures/validate.sh`: ALL REGEX CHECKS PASSED.
- Workspace-wide `cargo test --workspace` / `clippy --workspace` are blocked only by
  `ds-antilight` (concurrent in-flight work by another agent, not part of this change).
