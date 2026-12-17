# Ticket DS-192 — ds-antilight must re-send LED/backlight values after a daemon restart (device falls back to default rainbow animation)

- **Date:** 2026-12-17
- **Type:** bugfix (live incident: after a deckstack restart/reboot, base + knobs show the
  device's default rainbow-cycling backlight instead of ambilight colors)
- **Status: Implemented (e2be40a6f0389a3980a14f7f27b78f653fbaeab7)**

## Scope

`crates/ds-antilight/**` only (crate dir; package/bin `ds-antilight`). Alpha: breaking
changes fine. Do not touch other crates, salon-deck, or the daemon.

## Root cause (verified live 2026-12-17 ~07:31 CET)

- After the daemon restarted at 07:24, `ds get /controls` contains only
  `dial.brightness`, `keys/0.brightness`, `panel.image` — **no
  `/controls/base/led`, no `/controls/knobs/*/led`**: daemon state is rebuilt from
  client writes, so LED paths vanish on daemon restart until re-written.
- The running helper (PID 3596) reconnected to the control socket (DS-183) and
  re-resolved all selectors at 07:24:09 (`assignment 1 -> 3 target path(s)`, `2 -> 1`,
  `3 -> 15`), but has written nothing since: its `LedWriter.last` skip-unchanged map
  still holds the pre-restart values, so every offered value is "unchanged" and
  skipped. On the device side, a daemon restart re-registers the modules with no LED
  config, so the firmware runs its built-in default (rainbow cycle) — exactly the
  reported symptom on base + knobs.
- `LedWriter::invalidate()` (clears `last`) exists and is called on config change
  and placement-version change (pipeline.rs:250, pipeline.rs:376) but **not** on
  control-socket reconnect — the gap. DS-154 did the equivalent for stream frames
  (cold cache on transport loss); the LED writer needs the same cold-start on
  control reconnect.

## Task

1. In `src/writer.rs`, on a successful `do_reconnect()` (fresh control connection:
   connect + hello + auth + resubscribe), clear the skip-unchanged state —
   `last` and `last_raw` — so the next drain re-sends every planned value exactly once.
   Do it inside `do_reconnect` (covers both the outage path and the DS-183 watchdog
   path), logged once at info level ("control reconnected; re-sending N tracked value(s)").
2. Keep the storm rules: no per-value logging; the resync is silent after the one line.
3. Unit tests: after a simulated outage + `do_reconnect`, an unchanged offer is
   re-written (not skipped); without reconnect it is still skipped; `last_raw` hysteresis
   state is cleared too (DS-190 behavior re-arms). Use the existing test hooks
   (`force_stale`, mock client) in writer.rs tests.
4. Integration test if feasible with the existing private-vdev/mock harness: kill the
   control connection, bring it back, assert the LED paths are written again.
5. README: one paragraph under the reconnect/DS-183 section — after a daemon restart
   the helper re-sends all LED/backlight values once (device firmware defaults apply
   until then).

## Acceptance criteria

- `cargo fmt -p ds-antilight --check`, `cargo clippy -p ds-antilight --all-targets -- -D warnings`,
  `cargo test -p ds-antilight` all green (existing 84+ tests stay green, new ones added).
- Live verification (separate verify agent): deploy release binary, restart
  `deckstack.service` (the daemon — with the usual binary backup/restore procedure),
  WITHOUT restarting ds-antilight.service, and confirm via `ds get /controls/base/led`
  and `/controls/knobs/0/led` that the helper re-wrote them within ~30 s, and the
  journal shows the single resync line and no write storm.

## File ownership

`crates/ds-antilight/**` (+ ticket file status edit). Nothing else.

## Links

- DS-183 (control reconnect), DS-154 (cold frame cache on transport loss — the
  frame-plane analog of this fix), DS-190 (hysteresis state), DS-163..166 (storm rules),
  `crates/ds-antilight/src/writer.rs` (`LedWriter::do_reconnect`, `invalidate`, `last`).
