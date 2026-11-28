# Ticket DS-134 — daemon: disconnect registers, reconnect does not (live repro)

Date: 2026-11-28. Type: daemon bug investigation + fix + stack test.

## Symptom (live, SALON-003)

Base tilted to vertical: /devices shows base connected/vertical but ALL modules
"disconnected". Disconnects are published fine; re-attaches do not pop back. Also the
daemon restarted at 20:00 (watchdog?) while modules were being reconnected.
Investigate in crates/ds-daemon/src/device_task.rs + guard.rs + state.rs:
where do connect/disconnect events get published, why would a reconnect (same or new
serial, possibly new slot after DS-130) not re-register the module in /devices and
re-enable its controls?

## Test method (owner-suggested)

Faux-disconnect a USB slot in linux and re-enable: e.g.
  echo 0 > /sys/bus/usb/devices/<devpath>/authorized   (or the port's disable knob)
  ... observe daemon /devices + events ...
  echo 1 > .../authorized
Do it on the REAL deck with one module while watching /preview/api/state and the WS
event stream (subscribe /devices), and replay the same on the vdev via
`ds-vdevctl replug` / move. Also test the full consumer reaction: preview-webapp map
(updates live) and salon-deck (8766 /state.json placement rev) reacting to the pop-in.
Assert: after re-enable, module shows connected with correct slot within <=2 s, no
daemon restart, WS event deck/device/<serial>/connected published, controls work again.

Deliverables: root cause, fix + regression tests (vdev-level), a scripted test
(tools/ or tests/) for the faux-disconnect flow, evidence log under
docs/discovery/salon-001/ (prefix ds134-). Ticket updates in docs/tickets/.

## Links
DS-112, DS-120, DS-130, SALON-002, SALON-003.

---

## Resolution (DS-134, 2026-11-28)

Status: fixed, merged on main (d6b1821). Two root causes, both in the LIVE device loop
(`crates/ds-daemon/src/device.rs` — `daemon.rs` runs `device::spawn`, **not**
`device_task::spawn`; that is why the DS-130 fix in `device_task.rs` never reached the
running daemon).

### Root cause 1 — re-attaches are invisible to the connected-loop rescan

`service_connected`'s periodic rescan only re-read the base orientation and compared
`transport.module_slot(kind)` per kind. On the real HID transport the slot map is filled
once at `open_module` and never updated, and a module hot-plugged after the connect is
not open on the transport at all, so `module_id(kind)` is `None` for it and the rescan
skips it. Disconnects registered (reader-thread read error → `Disconnected` → full
reconnect, which re-opens only what is currently attached), but a later re-attach was
never noticed: no reconnect, no `deck/device/<serial>/connected`, `/devices` stays
"disconnected" until a daemon restart (the 20:00 watchdog restart). Live evidence at
19:57: the daemon booted "connected to hid:: 1 module(s) [base]" while knobs/dial were
already attached; they never popped back.

Fix (`device.rs`): at every connect, record the enumerated deck set
`hid_deck_set()` = `(serial, slot)` per attached module (`connect_once`, before the open
so a change in the gap still diffs on the next rescan). The connected-loop rescan
(`hid:` URIs only) re-enumerates and compares; any diff (hot-plug add, unplug, reseat to
another slot under the same serial) logs the diff and returns "gone" with
`reconnect_now`, so the run loop reconnects immediately (no `RESCAN_DOWN` delay):
detection ≤ 1 s rescan tick + open/handshake ≈ ≤ 2 s end to end, well inside the replug
budget. The reconnect re-opens all attached modules, re-handshakes, publishes
`connected` per module with its current `(slot, position, orientation)` payload (which
the `/devices` registrar upserts) and re-pushes the cached targets.

### Root cause 2 — a path-fallback serial panicked the device thread (the 19:57:09 crash)

When a module's USB serial is unreadable, `enumerate::module_id_for` falls back to the
OS path (`3-2.2.2:1.0`). `router::device_event` built `deck/device/3-2.2.2:1.0/connected`
and its `debug_assert!(validate_topic(..))` fired (`:` is not a valid topic segment
char, `.` splits segments) → panic in `ds-device` → supervisor exit 8 → watchdog
restart. Journal, 19:57:09: `panic in thread 'ds-device' ... bad device topic
deck/device/3-2.2.2:1.0/connected` followed by `supervisor: critical task 'ds-device' is
dead ... exiting 8`.

Fix (`router/topics.rs` + `router/mod.rs`): `topic_safe_serial()` maps every char that is
not a legal, non-separating topic segment char to `_` (`3-2.2.2:1.0` → `3-2_2_2_1_0`), and
`device_event` sanitizes through it, so the topic is valid in debug AND release builds.
The sanitized serial is also what the `/devices/<serial>` registry keys on (it derives
the key from the topic), and it is a legal state-path segment.

### Tests

- `router::tests::device_event_survives_a_path_fallback_serial` — no panic, valid 4-segment
  topic, state path legal, real serials unchanged.
- `device::tests::hid_deck_set_detects_hotplug_reseat_and_unplug` — the rescan comparison:
  add / reseat (same serial, new slot) / unplug all read as changes, unchanged deck does not.
- `crates/ds-daemon/tests/reconnect.rs` (real daemon binary + ds-vdev):
  `vdev_replug_reconnects_republishes_connected_and_repushes_the_frame`,
  `vdev_move_relinks_the_slot_and_publishes_moved_without_disconnecting`,
  `vdev_orientation_change_publishes_orientation_and_keeps_modules_connected`.
- `tools/faux_disconnect_test.py` — scripted replay: `vdev` mode boots a private
  ds-vdev + freshly built daemon and drives `replug`/`move` through the real device
  task; `live` mode captures the real deck (read-only) and performs the single-module
  sysfs faux-disconnect (`authorized` 0→1, immediate restore, base MCU excluded) when
  the knob is writable. Evidence under `docs/discovery/salon-001/ds134-*`.

### Residual risk

- The running daemon still has the old code until the fixed build is deployed and the
  service restarted (out of scope here — the daemon was not restarted by this ticket);
  until then the live symptom persists by design.
- The hid enumeration runs once per 1 s rescan tick on `hid:` URIs (same policy DS-130
  chose for `device_task`); a module that enumerates but can never be opened (udev
  permissions) is recorded at connect, so it does not flap the loop.
- A transient empty enumeration (USB churn) triggers one reconnect cycle; it
  self-heals on the next tick.
- Live re-verification of the ≤ 2 s re-registration on the real deck requires the
  deployed fix; the sysfs toggle itself additionally needs root (unprivileged sessions
  degrade to the read-only capture).

