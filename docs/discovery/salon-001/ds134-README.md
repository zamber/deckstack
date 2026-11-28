# DS-134 evidence — "disconnect registers, reconnect does not" (SALON-003)

Captured 2026-11-28 by `tools/faux_disconnect_test.py` (DS-134 ticket
`docs/tickets/2026-11-28-reconnect-registration-bug.md`).

## Files (prefix `ds134-`)

- `ds134-vdev-summary.json` / `ds134-vdev-events.jsonl` / `ds134-vdev-dom.html` /
  `ds134-vdev-shot.png` — **vdev replay through the real device loop** (private ds-vdev +
  the freshly built `target/debug/ds-daemon`, fixed code): `replug` → all 6 modules
  disconnected then re-connected in **1.70 s** (≤ 5 s budget) with one
  `deck/device/<serial>/connected` WS event per module carrying slot/position/
  orientation, and the cached key frame re-pushed; `move keys 3-1` → slot re-linked to
  `3-1` (position 24) in **1.55 s** (≤ 2 s) with a `moved` event, connection stayed
  "connected"; webapp DOM re-rendered (`devices: 6`).
- `ds134-live-summary.json` / `ds134-live-events.jsonl` / `ds134-live-dom.html` /
  `ds134-live-shot.png` — **live deck, read-only capture** (dynamic preview port 39617
  read from `/run/user/1000/deckstack/http.port` via `ds-preview-link`): sysfs shows
  dial `3-2.1.2.3` (MHDD01AA221252301435) and knobs `3-2.4.4` (MHKB03AA221252301767)
  physically attached (`authorized=1`, VID 2516) while `/devices` still reports them
  **"disconnected"** and the webapp renders `devices: 5`, base `vertical` — the live
  symptom with the pre-fix binary still running. The sysfs `authorized` toggle was
  **not performed**: the knob is root-owned and this session has no passwordless sudo
  (`authorized_writable=false` for every module), so the script degraded to the
  read-only capture instead of touching the hardware. The single-module toggle
  (rollers `3-2.1.1.4` when present, else one non-base module; base MCU excluded;
  immediate restore in a `finally`) is implemented in `live` mode and runs as soon as
  the knob is writable.

## Root causes (see the ticket's Resolution section)

1. The live device loop (`crates/ds-daemon/src/device.rs`, the one `daemon.rs` actually
   spawns) never compared the hid enumeration against the open module set in its
   connected-loop rescan — DS-130 added that comparison only to the unwired
   `device_task.rs`. A re-attached module was therefore never opened/handshaken/
   republished; only a full disconnect (reader error) triggered a reconnect.
2. `router::device_event`'s `debug_assert` panicked on a path-fallback serial
   (`deck/device/3-2.2.2:1.0/connected` — `:` is not a valid topic segment char), killing
   the `ds-device` thread at 19:57:09 (supervisor exit 8 → watchdog restart at 20:00).

Fixes: `device.rs` records the enumerated `(serial, slot)` deck set at every connect and
the 1 s rescan re-enumerates and reconnects immediately (no down-delay) on any diff;
`router/topics.rs::topic_safe_serial` sanitizes the serial so the topic is always valid.
Regression tests: `cargo test -p ds-daemon` (224 lib + 8 + 3 integration, incl.
`crates/ds-daemon/tests/reconnect.rs` replug/move/orientation through the real daemon
binary) — all green.
