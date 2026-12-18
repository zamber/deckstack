# DS-194 live verification — env-independent backend detection + idle reconnect loop gone

Ticket: `docs/tickets/2026-12-18-ambilight-no-session-env-and-idle-reconnect-loop.md`.
Fix under test: code commit **b3442b31e859770687a60fab4a1686d331699ba9** (`DS-194: ambilight
backend detection must not depend on session env + idle watchdog reconnect loop`);
ticket-status commit / HEAD at verify time: **ebbf4dd2a6c33c1090de2f8d1b3de69e6ebb40e0**
(`git pull --ff-only origin main` → already up to date; both commits confirmed).
Date: 2026-12-18, 11:00–11:10 CET. Verify agent: read-only `ds get` only; no /controls
writes; no code changes. Restarted: **only** the ambilight helper user unit
(`ds-ambilight.service`, discovered via `systemctl --user list-units | grep -i ambilight`;
executes `/var/home/catwars/repos/deckstack/target/release/ds-ambilight` — note the binary
on disk is `ds-ambilight`, the journal log prefix is `ds-antilight:`, and the cargo package
is `ds-ambilight`, crate `crates/ds-ambilight`; `cargo test -p ds-antilight` fails with
"did not match any packages; a package with a similar name exists: `ds-ambilight`", so the
real package name is `ds-ambilight`). `deckstack.service`, `salon-deck.service`, timers and
stormguard were NOT touched.

## 0. Live bug state before the fix (captured 11:00–11:02)

- Helper `ds-ambilight.service` MainPID **3604**, active since 2026-12-17 12:53:58 CET,
  NRestarts=0; `/proc/3604/exe` → `target/release/ds-ambilight`, sha256
  **`0d169e993e1ffdd7617593bb1c95ba66fd531e0c71fe94bc402d84b42f2cae72`** (old pre-DS-194 build,
  12 027 944 B, mtime 12-17 08:16).
- `/proc/3604/environ` had **no** `XDG_SESSION_TYPE`, `WAYLAND_DISPLAY`, `DISPLAY` (only
  `DBUS_SESSION_BUS_ADDRESS`, `XDG_RUNTIME_DIR`, …) — the boot race from the ticket.
- Journal since boot 12:53: **1765** `control reconnected; re-sending 2 tracked value(s)`
  lines (one every 30 s; last two: 10:56:15, 10:56:45) and exactly one
  `no screen backend at startup; re-probing every 10s` (gru 17 12:53:59), **zero**
  `screen backend found` in 22 h.
- `ds get /controls` → only `dial`, `keys`, `panel`; `ds get /controls/base/led` and
  `/controls/knobs/0/led` → `ds: path not found [exit 2]` — the device ran its default
  gradient (reported symptom). Selectors resolve fine (`--resolve`).

## 1. Build + tests (11:00)

- `cargo test -p ds-antilight` → error "package ID specification `ds-antilight` did not match
  any packages; a package with a similar name exists: `ds-ambilight`" → real package
  **`ds-ambilight`**.
- `cargo test -p ds-ambilight` → **91 passed, 0 failed, 0 ignored** (lib 81 in 1.74 s,
  main 0, integration `tests/vdev.rs` 10 in 48.21 s, doc-tests 0). Expected 91 green ✓
  (includes the new DS-194 tests: `ds194_candidate_backends_kwin_regardless_of_session`,
  watchdog liveness test).
- `cargo build --release -p ds-ambilight` → OK (exit 0, 5.72 s incremental).
  Build output `target/release/ds-ambilight` sha256
  **`beba540739df0617cefa4834bfce8fdbf4c54b6fd1345665de2f348d34556197`** (12 027 736 B,
  mtime 12-18 11:00).

## 2. Env-independence proof — scrubbed-env manual run (bug 1 regression test, 11:02:40–11:02:55)

Command (new build, session env scrubbed, live daemon, 15 s):

```
env -u XDG_SESSION_TYPE -u WAYLAND_DISPLAY -u DISPLAY \
  target/release/ds-ambilight \
  --config /var/home/catwars/repos/salon-deck-ports/salon-002-ds112-port/config/ambilight.json \
  --duration 15 2>&1 | tee /tmp/ds194-scrubbed.log
```

Full log (`/tmp/ds194-scrubbed.log`, 4 lines, exit 0, self-terminated after 15 s):

```
[INFO] ds-antilight: screen backend candidate: kwin-screenshot
[INFO] ds-ambilight 0.1.0 starting: source=Screen poll=10Hz writer=20Hz targets=["screen"] write_cap=10/s
[INFO] ds-antilight: config reloaded from .../salon-002-ds112-port/config/ambilight.json (4 assignment(s))
[INFO] ds-antilight: screen backend found: kwin-screenshot; re-probing stops
```

**`screen backend found: kwin-screenshot` with `XDG_SESSION_TYPE`/`WAYLAND_DISPLAY`/`DISPLAY`
all unset** — `candidate_backends()` now checks the `org.kde.KWin.ScreenShot2` bus-name
ownership first (source.rs), exactly the DS-194 fix. After the run, `ds get` showed LED writes
landed: `/controls/base/led` = `#3c353d` b37, `/controls/knobs/{0,1,2}/led` =
`#3d2f37`/`#2b2227`/`#141417` b38, `/controls/dial/brightness` 35, `/controls/keys/0/brightness` 35.

## 3. Deploy + helper restart (11:03)

- Backup of the OLD binary taken from the running exe (cargo's release build had already
  replaced the directory entry, so `/proc/3604/exe` showed "(deleted)"):
  `cp -p /proc/3604/exe target/release/ds-ambilight.pre-ds194-20261218` → sha256
  **`0d169e993e1ffdd7617593bb1c95ba66fd531e0c71fe94bc402d84b42f2cae72`** (== old build ✓,
  12 027 944 B). Older `ds-antilight.pre-ds191-20261206`, `.pre-ds192-20261217`,
  `.pre-ds192b-20261217` kept untouched.
- Install via cp-to-.new + mv: `cp ds-ambilight ds-ambilight.ds194-new` (sha **beba5407…**) →
  `mv ds-ambilight.ds194-new ds-ambilight` at 11:03 → deployed
  `target/release/ds-ambilight` sha256 **`beba540739df0617cefa4834bfce8fdbf4c54b6fd1345665de2f348d34556197`
  == build sha** ✓.
- `systemctl --user restart ds-ambilight.service` at **2026-12-18 11:03:13 CET** (rc=0).
  After: **ActiveState=active SubState=running NRestarts=0**, MainPID **2248931**,
  ExecMainStartTimestamp 2026-12-18 11:03:13.
- `/proc/2248931/exe` sha256 = **`beba5407…`** == deployed build ✓ (new code loaded).
- Env note: the restarted PID's `/proc/2248931/environ` **does** now contain
  `XDG_SESSION_TYPE=wayland`, `WAYLAND_DISPLAY=wayland-1`, `DISPLAY=:0` — the user-manager
  environment has them since the session came up (`systemctl --user show-environment`),
  unlike at the 12:53 boot when PID 3604 got none. So "still lacks" is not reproducible on
  this restart; the env-independence proof is the scrubbed-env run in §2 (same binary, all
  three vars unset → backend found). The unit file itself sets no session vars.

## 4. Journal verdict after restart (helper unit, since 11:03:13)

Non-DEBUG lines since restart: **8 total**, 4 of which are systemd start/stop lines; the
helper emitted exactly:

```
gru 18 11:03:13.290540 bazzite ds-ambilight[2248931]: [INFO] ds-antilight: screen backend candidate: kwin-screenshot
gru 18 11:03:13.291382 bazzite ds-ambilight[2248931]: [INFO] ds-ambilight 0.1.0 starting: source=Screen poll=10Hz writer=20Hz targets=["screen"] write_cap=10/s
gru 18 11:03:13.292084 bazzite ds-ambilight[2248931]: [INFO] ds-antilight: config reloaded from .../ambilight.json (4 assignment(s))
gru 18 11:03:13.350121 bazzite ds-ambilight[2248931]: [INFO] ds-antilight: screen backend found: kwin-screenshot; re-probing stops
```

- `screen backend found: kwin-screenshot; re-probing stops`: **exactly 1** ✓
- `no screen backend`: **0** ✓
- `control reconnected`: **0** since restart ✓

`/controls` via read-only `ds get` after restart — all present:

```
/controls/base/led        brightness: 37  color: #3c353d  mode: static
/controls/knobs/0/led     brightness: 38  color: #3d2f37  mode: static
/controls/knobs/1/led     brightness: 38  color: #2b2227  mode: static
/controls/knobs/2/led     brightness: 38  color: #141417  mode: static
/controls/dial/brightness 35
/controls/keys/<n>/brightness  0: 35, 1..14: 40   (all 15 keys present)
```

## 5. base/led vs CaptureActiveScreen ground truth (11:04)

Owner of `org.kde.KWin.ScreenShot2`: `org.kde.KWin.ScreenShot2` (kwin_wayland, pid 4137).
At **2026-12-18 11:04** (fifo on fd 3 so no bytes were lost):
`busctl --user call org.kde.KWin.ScreenShot2 /org/kde/KWin/ScreenShot2 org.kde.KWin.ScreenShot2 CaptureActiveScreen a{sv}h 1 include-cursor b false 3 3>/tmp/ds194-cap.fifo`
→ reply `a{sv} 7 "format" u 16 "height" u 1440 "scale" d 1 "screen" s "DP-1" "stride" u 13760 "type" s "raw" "width" u 3440`;
captured 19 814 400 B = 13760×1440 raw BGRA. Decoded (3440×1440, stride 13760, BGRA→RGB):

| region | avg RGB | hex |
|---|---|---|
| bottom 10 % (rows 1296–1439) | (57, 49, 55) | **#393137** |
| whole screen | (39, 33, 34) | #272122 |
| top 10 % | (36, 30, 30) | #241e1e |

Live at the same moment: `/controls/base/led` = **#3c353d** = RGB(60, 53, 61), brightness 37.
Per-channel delta vs bottom-10 % ground truth: **ΔR 3, ΔG 4, ΔB 6** (captures ~1 min apart,
static screen) — ballpark match, definitely not the default gradient and not black ✓.
Knobs (band/gradient): #3d2f37, #2b2227, #141417 — a left→right darkening band of the screen,
consistent with the `band` mode + `gradient` palette on a screen that is bright on the left.

## 6. Idle loop check (bug 2) — 3 min window, static screen

Window **2026-12-18 11:06:17 → 11:10:01 (3 min 44 s)**, helper journal
(`journalctl --user -u ds-ambilight.service --since '2026-12-18 11:06:17'`):

- total journal lines in the window: **0** ("-- No entries --")
- `control reconnected` lines: **0** (previously one every 30 s; 1765 since the 12:53 boot) ✓
- non-DEBUG lines: **0** (< 10 ✓)

The DS-194 watchdog fix (liveness `get /meta` refreshes `last_ok` before any reconnect,
writer.rs `watchdog()`) holds: no reconnect, no resend, no log while idle.

## 7. Stability — 10 samples of /controls/base/led every 3 s (11:06:17–11:06:44)

```
sample  1 11:06:17 brightness: 37 color: #3c353d mode: static
sample  2 11:06:20 brightness: 37 color: #3c353d mode: static
... (identical) ...
sample 10 11:06:44 brightness: 37 color: #3c353d mode: static
```

**10/10 present**, value constant (static screen → screen-derived color stable), no flicker;
DS-190 hysteresis intact after the DS-192/DS-194 interplay ✓. Unit still
active/running NRestarts=0 at 11:10:14, `/proc/2248931/exe` sha still beba5407….

## 8. Re-plug code check (read-only, ds-daemon) — hub re-plugged 10:14 today; not re-plugged by me

Where LED state is re-applied to a (re)registered module:

- `/controls/**/led` + backlight paths flow from the state task into the latest-wins
  `LedLane` (`state.rs:216-238`, `device::led_lane_key` maps `/controls/base/led` →
  `base-led`, `/controls/knobs/<n>/led` → `led:knobs`, `/controls/keys/<n>/brightness` →
  `backlight:keys`, `/controls/dial/brightness` → `backlight:dial`).
- On device (re)connect the daemon does a full re-push of cached targets:
  `device.rs` `repush_cache()` (:775, called at :976 after handshake — "Full re-push of the
  cached frames/LEDs after the (re)connect (DS-112 req 3)"), and the frames service marks
  its per-target last-sent cache cold on every transport attach/detach
  (`frames/service.rs` `set_transport`, DS-154), so the next frame per target is resent
  unconditionally. `device_task.rs` has the equivalent `latest` cache + `repush()` on
  connect / reconnect / re-key (:621, :684, :736, :857 → :1026).
- **Finding (follow-up, NOT fixed — out of scope):** the LED lane's own dedup-invalidation
  mechanism is defined but appears **unwired**: `LedLane::invalidate()` (led.rs:125, bumps
  `generation`, which makes the writer clear its `last` dedup cache, led.rs:180-191, "DS-120
  re-push after a hot-plug reconnect") has **no caller anywhere in ds-daemon** (repo-wide
  grep for `.invalidate()`: only `ds-ambilight`'s own writer in `pipeline.rs`), and
  `LedLane::set_transport` (led.rs:118, called with `None` on disconnect at device.rs:1351
  and `Some` on connect at :953) does **not** bump `generation` — unlike
  `frames/service.rs::set_transport`, which clears its cold cache inline. Consequence: after
  a hub re-plug, a re-submitted LED value that is unchanged would be deduped by the lane
  writer and might not reach the re-registered module until the screen color changes.
  Recommend a follow-up ticket to call `led.invalidate()` (or bump generation inside
  `LedLane::set_transport`) on every device (re)connect. Not patched here; the real hub was
  not re-plugged.

## 9. Rollback plan (not needed — all green)

If anything had failed: `cp target/release/ds-ambilight.pre-ds194-20261218` back over
`target/release/ds-ambilight` (sha 0d169e99…) + `systemctl --user restart
ds-ambilight.service`. Not invoked; no code was patched at any point.

## 10. Summary

| check | result |
|---|---|
| cargo test -p ds-ambilight | 91 passed / 0 failed ✓ |
| build sha256 | beba540739df0617cefa4834bfce8fdbf4c54b6fd1345665de2f348d34556197 |
| old binary sha256 (backup .pre-ds194-20261218) | 0d169e993e1ffdd7617593bb1c95ba66fd531e0c71fe94bc402d84b42f2cae72 |
| scrubbed-env run (no XDG_SESSION_TYPE/WAYLAND_DISPLAY/DISPLAY) | `screen backend found: kwin-screenshot` + LED writes ✓ |
| deployed == build sha; /proc/2248931/exe == build sha | ✓ |
| unit after restart | active/running, NRestarts=0, PID 2248931 ✓ |
| `screen backend found: kwin-screenshot; re-probing stops` | exactly 1 ✓ |
| LED keys present (base/knobs 0-2 led, dial/keys brightness) | ✓ |
| base/led vs CaptureActiveScreen bottom-10 % | #3c353d vs #393137 → ΔR3 ΔG4 ΔB6 ✓ |
| idle 3 min 44 s window | 0 lines, 0 `control reconnected` ✓ (<10 non-DEBUG) |
| stability 10×3 s | 10/10 present, stable ✓ |
| re-plug re-apply code check | frames cold-cache re-push wired; LED lane `invalidate()` has no caller in ds-daemon → flagged as follow-up |
