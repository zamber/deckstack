# Ticket DS-165 — ds-ambilight log/watcher storm-proofing

Date: 2026-11-29. Type: robustness (incident follow-up). Status: **Implemented** (2026-11-29, `0e76a8c` on main): ds-antilight change-only logging, log-rate self-limit, watch min-interval, write cap.

## Incident summary (2026-11-29 15:27–15:32, system-wide stall; 2nd occurrence)

salon-deck rewrote `ambilight.json` every device pass (~2/s) → the `ds-ambilight`
watcher re-fired on every rewrite → per-event DEBUG logging flooded (~850 lines/min)
→ journald storm; load 5.4, kwin/libinput/steam/discord starved. `ds-antilight.service`
is STOPPED since the incident (deckstack.service untouched, RUNNING). Rate-limit
drop-ins `~/.config/systemd/user/*.service.d/10-stormguard.conf` exist — do not remove
them; fold them into the packaged unit (DS-160) when touched.

## Scope

Storm-proofing of the ambilight helper (crate on disk: `crates/ds-ambilight` — the
DS-151 crate; see DS-159 ownership note).

## Task

1. **No per-event DEBUG**: nothing logs per received event/frame/watch-notification at
   DEBUG or above in a loop; logs fire only on actual state changes (config changed,
   source connected/lost, write failures), once per transition. `RUST_LOG=info` in the
   unit + the systemd `RateLimit*` drop-in are the backstop.
2. **Min-interval config watch**: poll/inotify the `amblight.json` path at most every
   N seconds (default 1 s) regardless of fs-event count, and only reload when the file
   hash changed (fixed point: our own writes never re-trigger a reload — we don't write
   this file; assert the watch target is not self-written).
3. **Writer dedup**: LED writes to `/controls/*/led` go through the existing latest-wins
   lane with hash-compare — if the computed colour equals the last written value for
   that path, skip the write (count in the crate's stats/log-once-per-minute).
4. Frame source loop: `/preview/ws` frame op and the ffmpeg camera pipe keep their
   rates, but colour extraction is change-gated as above; no per-frame logs.

## Acceptance criteria

- Idle journal rate for ds-antilight.service < 5 lines/min after the fix, verified live
  with the unit running against the vdev daemon (own ds-vdev; shared demo socket
  read-only): 60 s idle + 60 s with a flapping config writer at 2/s → log lines flat,
  reloads ≤ 1/s and only on hash change, LED writes deduped (identical colour → 0
  writes).
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace` green; unit tests for hash-compare skip + min-interval watch
  + fixed-point check.
- Never restart deckstack.service; no hardware / /dev/video* (camera pipe only against
  a vdev/file source in tests).

## File ownership (avoid parallel-agent conflicts)

- The ambilight crate tree on disk (`crates/ds-ambilight/**` per DS-159 = the DS-151
  crate directory), its unit packaging file only insofar as DS-160 coordinates.
- **Not owned here**: `crates/ds-daemon/**` (DS-163), salon worktree (DS-164),
  `tools/stormguard.py` (DS-166), `docs/agents.md`, root Cargo.toml, other crates.

## Links

Incident 2026-11-29 15:27–15:32; DS-151/DS-159 (crate + selectors), DS-163 (daemon
guards), DS-164 (salon write debounce), DS-166 (stormguard), DS-144 (LED lane),
`~/.config/systemd/user/*.service.d/10-stormguard.conf`.
