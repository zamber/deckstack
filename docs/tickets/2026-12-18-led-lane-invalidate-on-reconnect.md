# Ticket DS-195 — ds-daemon LED lane never invalidates its dedup cache on (re)connect: unchanged LED values are not re-sent to a re-plugged module

- **Date:** 2026-12-18
- **Type:** bugfix (live symptom: after re-plugging the hub, base/knobs keep the device's
  default color gradient until some value *changes*)
- **Status: Open**

## Scope

`crates/ds-daemon/src/led.rs` (plus its tests). No other files.

## Root cause (flagged by the DS-194 verify agent, confirmed by code read 2026-12-18)

- `LedLane::invalidate()` (led.rs:125) bumps `generation`; the writer loop clears its
  per-module dedup cache `last` when `generation` changes (led.rs:185-190) — this is the
  DS-120 re-push mechanism.
- **Nothing ever calls `invalidate()`** (grep: no caller outside tests), and
  `LedLane::set_transport` (led.rs:118) just swaps the transport without bumping
  generation.
- On hub re-plug the device task calls `repush_cache` (device.rs:975/1218), which
  re-submits cached `/controls/*` LED pushes into the lane — but the writer dedups them
  against the stale `last` map (generation unchanged), so unchanged values are skipped
  and the freshly registered module keeps its firmware default (gradient) until a value
  actually changes.

## Task

1. In `LedLane::set_transport`, when installing a transport (`Some`), bump the generation
   (call `self.invalidate()`) so the next batch re-sends current values even if unchanged.
   `None` (detach) must not bump. Update the doc comments to say the lane self-invalidates
   on (re)attach.
2. Test in `led.rs` tests using the existing MockTransport harness:
   - submit `/controls/base/led` color A, wait until sent (sent_count >= 1);
   - re-submit the SAME value A, wait a bit, assert still only 1 base report (dedup works
     while connected);
   - `set_transport(None)`, then `set_transport(Some(new mock))`, re-submit same value A;
   - assert the new mock receives the report (re-sent after reconnect) — this is the
     regression test for DS-195 (fails without the generation bump).
3. No logging changes needed (transitions already logged elsewhere); keep storm rules.

## Acceptance criteria

- `cargo test -p ds-daemon led` green incl. the new test; full `cargo test -p ds-daemon`
  green; `cargo fmt --check` + `cargo clippy -p ds-daemon --all-targets -- -D warnings`
  clean.
- CI green on the pushed head.
- (Live re-plug verification optional/risky — the vdev/mock test is the proof; the
  verify agent may additionally do a real hub re-plug only if the owner is present.)

## File ownership

`crates/ds-daemon/src/led.rs`, this ticket file.

## Links

- DS-120 (re-push after hot-plug reconnect — the intent), DS-154 (frame-plane cold cache
  on transport loss — the frames analog), DS-194 verify evidence
  `docs/discovery/salon-001/verification-ds194-deploy.md` (flagged the missing caller),
  `crates/ds-daemon/src/led.rs` (`set_transport`, `invalidate`, `run_writer` gen check),
  `crates/ds-daemon/src/device.rs` (`repush_cache`).
