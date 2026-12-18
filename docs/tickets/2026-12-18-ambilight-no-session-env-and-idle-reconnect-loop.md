# Ticket DS-194 — ambilight finds no screen backend when the systemd user service lacks session env; plus a 30 s idle reconnect loop in the LED writer

- **Date:** 2026-12-18
- **Type:** bugfix (live incident: after reboot + hub re-plug, base/knobs show the device's
  default color gradient, keys backlight desynced)
- **Status: Implemented (b3442b31e859770687a60fab4a1686d331699ba9)**

## Scope

`crates/ds-antilight/**` only (crate dir; package/bin `ds-antilight`). Alpha: breaking OK.

## Root cause (verified live 2026-12-18 ~10:40 CET)

The box rebooted 2026-12-17 12:53. The `ds-antilight` user service (PID 3604) started with
only `DBUS_SESSION_BUS_ADDRESS` in its environment — **no `XDG_SESSION_TYPE`, no
`WAYLAND_DISPLAY`, no `DISPLAY`** (the session env import raced the service start at
boot; the user manager env has them now, but the process never got them). Consequences:

- `session_kind()` returns `Session::Other`, and `candidate_backends()` matches on
  session FIRST: `Session::Other => Vec::new()` — so even though the KWin bus name
  `org.kde.KWin.ScreenShot2` IS owned (`kwin_running == true`), the candidate list is
  empty. The helper logged `no screen backend at startup; re-probing every 10s` at
  12:53:59 and **never** logged `screen backend found` since — 21 h of silent (DEBUG-only
  in release) failed probes. No screen frames -> no LED/backlight writes -> the device
  runs its built-in default gradient on base/knobs (exactly the reported symptom).
  Selector resolution is NOT affected (it uses the daemon socket): `--resolve` shows all
  assignments resolving fine.
- Separately, the LED writer's DS-183 watchdog reconnects every 30 s while idle
  (`control reconnected; re-sending 2 tracked value(s)` every 30 s in the journal):
  when all offers are skip-unchanged there are no control round-trips, `last_ok` goes
  stale, and the watchdog reconnects — which since DS-192 also clears `last`, so an idle
  helper re-sends its tracked values every 30 s forever.

## Task

1. **Backend detection independent of session env** (`src/source.rs`):
   `candidate_backends()` must check `kwin_running` (the D-Bus ownership probe)
   **first**, regardless of `session` — if `org.kde.KWin.ScreenShot2` has an owner,
   KWin capture is available, full stop. Session env only gates the remaining candidates
   (Wayland: pipewire; X11: x11grab with DISPLAY). `Session::Other` + kwin_running ->
   `[KwinScreenshot]`. Add unit tests: Other+ kwin -> kwin candidate; Other + no kwin ->
   empty; Wayland unchanged; X11 unchanged.
2. **Idle watchdog must not reconnect-loop** (`src/writer.rs`): in `watchdog()`, when the
   last successful round-trip is stale, first issue a cheap liveness op through the
   normal path (e.g. `get /meta` via the client, one op) — on success that refreshes
   `last_ok` via `note_ok` and NO reconnect happens; only on op failure do the
   existing outage -> reconnect -> backoff. The 30 s `control reconnected` lines must
   disappear when idle. DS-192 semantics unchanged: a REAL reconnect still clears
   `last`/`last_raw` and re-sends once. Unit test: with an always-healthy mock client,
   forcing stale `last_ok` must NOT trigger `do_reconnect` (no resend), while a failing
   client must. Rate-limit any new log line to once per outage/window (storm rules).
3. README: note that KWin capture is detected via the user bus, not session env, so
   the helper works when systemd starts it before the session env is imported.

## Acceptance criteria

- `cargo fmt -p ds-antilight --check`, `cargo clippy -p ds-antilight --all-targets -- -D warnings`,
  `cargo test -p ds-antilight` green (existing 88 + new tests).
- Live verification (verify agent): deploy release binary (backup `.pre-ds194-*`),
  restart the helper unit, confirm via journal: `screen backend found: kwin-screenshot`
  even though the service env lacks session vars (check /proc/<pid>/environ), LEDs
  written (`ds get /controls/base/led`, `/controls/knobs/0/led` present and
  screen-derived), and NO `control reconnected` line repeating every 30 s while idle
  (count in a 2-min window <= 1). Also prove the env-independence directly: run the
  new binary manually with `env -u XDG_SESSION_TYPE -u WAYLAND_DISPLAY -u DISPLAY ... --duration 15`
  against the live daemon and confirm it still finds kwin-screenshot and writes.
- Re-plug resilience: after a `ds-vdev`-style or real re-plug, LED paths remain/were
  re-established (DS-192 covers daemon restart; device re-plug is covered because the
  daemon keeps /controls state and the device is re-driven by the daemon's own
  re-registration; verify with a real re-plug if safe, else document).
- CI green on the pushed head.

## File ownership

`crates/ds-antilight/**`, this ticket file. Nothing else. The live systemd unit is NOT in
the repo — do not edit it from the repo; the verify agent may adjust the live unit only if
strictly needed (prefer the code fix).

## Links

- DS-191 (blacklist fallthrough), DS-192 (resend after control reconnect), DS-183
  (watchdog), DS-188 (KWin capture), `crates/ds-antilight/src/source.rs`
  (`candidate_backends`, `session_kind`, `screenshot2_owner`),
  `crates/ds-antilight/src/writer.rs` (`watchdog`, `do_reconnect`).
