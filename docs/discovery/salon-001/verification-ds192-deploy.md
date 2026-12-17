# DS-192 live verification — deploy + daemon-restart test (ROLLED BACK: deployed fix was not loaded into the running helper)

Ticket: `docs/tickets/2026-12-17-antilight-invalidate-on-reconnect.md`.
Fix under test: `e2be40a6f0389a3980a14f7f27b78f653fbaeab7` (LedWriter.do_reconnect clears
`last` + `last_raw`, one info line "control reconnected; re-sending N tracked value(s)");
ticket-status commit `cceee75`. HEAD at verify time: `cceee75` (`git pull --ff-only` →
already up to date; both commits confirmed ancestors of HEAD).
Date: 2026-12-17, 07:39–07:56 CET. Verify agent: read-only `ds get` only; no /controls
writes; no code changes. Restarts performed: `deckstack.service` only (twice: test +
rollback). The helper user unit `ds-ambilight.service` and `salon-deck.service` were NOT restarted
(forbidden by the verify authorization).

Note on names: the helper unit is `ds-ambilight.service` (user unit), executing
`/var/home/catwars/repos/deckstack/target/release/ds-ambilight` directly (confirmed via
`systemctl --user cat ds-ambilight.service`: `ExecStart=/var/home/catwars/repos/deckstack/target/release/ds-ambilight --config /var/home/catwars/repos/salon-deck-ports/salon-002-ds112-port/config/ambilight.json`).
Cargo package `ds-ambilight` (crate `crates/ds-ambilight`), bin `ds-ambilight`. The log prefix in the journal is
`ds-antilight:`. The daemon unit `deckstack.service` executes
`/home/catwars/Applications/deckstack-0.1.0/bin/ds-daemon`.

## 1. Build + tests

- `cargo test -p ds-ambilight` → **88 passed, 0 failed** (lib 78/78 in 1.74 s; integration 10/10
  in 48.08 s; doc-tests 0). Matches the expected 88.
- `cargo build --release -p ds-ambilight -p ds-daemon` → OK in 39.38 s.
  - build output `target/release/ds-ambilight` sha256 **`7dcbb731574256163e9aca031c931d979feb9fcd1f9630d866bce3e5bf5134bb`**
  - build output `target/release/ds-daemon` sha256 **`be625c288c99390890422520a84446de9ffe0f544f13143f7d379881a929cbcb`**
- `strings` check: running helper exe (c25b65f2…, see §2) contains **0** occurrences of
  `re-sending`; the new build contains **1** → the fix is only in the new binary.

## 2. Deploy (files only; no unit restarted at this step)

- Running helper before deploy: `ds-ambilight.service` MainPID **3596** (active since 2026-12-16
  23:31:31, NRestarts=0), `/proc/3596/exe` → `target/release/ds-ambilight (deleted)`, sha256
  **`c25b65f2083033ed7b4eb155814a48adbf99ba8c2b05e392dfe61fb9093c8474`** (the DS-191 build;
  the inode shows "(deleted)" because the release rebuild replaced the directory entry).
- Backup of the current (pre-ds192) helper binary taken from the running exe, DS-191 §2
  style: `cp /proc/3596/exe target/release/ds-antilight.pre-ds192-20261217` at
  **2026-12-17T07:49:19+01:00** → sha256 c25b65f2… (identical). Older
  `ds-antilight.pre-ds191-20261206` kept untouched.
- Install via cp-to-.new + mv at **2026-12-17T07:49:25+01:00**:
  `cp ds-ambilight ds-ambilight.ds192-new && sync && mv ds-ambilight.ds192-new ds-ambilight` → deployed sha256
  **7dcbb731… == build output** ✓ (12 030 528 B).
- Daemon: `cp /home/catwars/Applications/deckstack-0.1.0/bin/ds-daemon
  ds-daemon.pre-ds192-20261217` at **07:49:22** (old sha256
  **`d8a9b53663d553ebc418bdd7371f17eee32eba2ba80105b8671412e00b23ab44`**), then
  `cp target/release/ds-daemon ds-daemon.ds192-new && mv … ds-daemon` at **07:49:22** →
  deployed sha256 **be625c28… == build output** ✓ (17 949 920 B). All older
  `ds-daemon.pre-*` files kept.

## 3. Key live test — restart the DAEMON only

- `systemctl --user restart deckstack.service` at **2026-12-17T07:52:20+01:00** (rc=0).
  After: **ActiveState=active SubState=running NRestarts=0**, MainPID **1244964**,
  ExecMainStartTimestamp 2026-12-17 07:52:21, `/proc/1244964/exe` sha256 **be625c28…**
  (fresh daemon build loaded) ✓. New preview port from
  `/run/user/1000/deckstack/http.port`: **43909** (was 45169).
- Helper NOT restarted: MainPID still **3596**, NRestarts=0, exe still **c25b65f2…**
  — empirical proof that a daemon restart does not restart/re-exec the helper (DS-183
  reconnects in-process).
- Daemon journal around the restart: clean handback ("stopped cleanly (exit 0)",
  "handing hid: back on a fresh connection", per-device "leave software mode"), then fresh
  start; **0 WARN**, 19 non-debug lines since 07:52:21.

## 4. /controls before vs immediately after the daemon restart

Before (07:52:10) and 5 s after the restart (07:52:26) — identical, wipe reproduced:

```
dial: {"brightness":20}
keys: {"0":{"brightness":20}}
panel: {"image":{"kind":"file","path":"/var/home/catwars/.local/state/salon-deck/panel.png"}}
```

`ds get /controls/base/led` → `ds: path not found: /controls/base/led [exit 2]`;
`ds get /controls/knobs/0/led` → exit 2. (Pre-test state since the 07:24 control-state
rebuild — placement v3→v4 — had the same three keys only.)

## 5. Resync poll + stability samples — NO resync occurred

- Poll every 5 s, 13 samples, **07:52:33 → 07:53:33** (60 s): `/controls/base/led` absent
  (exit 2) at every sample; `/controls/knobs/0/led` absent; `/controls/keys/0/brightness`
  = 20 (present — written by salon-deck, not the helper). **The DS-192 resync did not
  happen within 60 s.**
- Stability, 11 samples every 3 s, **07:54:53 → 07:55:23**: `/controls/base/led` absent
  (exit 2) at all 11 samples; `/controls/dial/brightness` stable at 20 (no flicker —
  DS-190 hysteresis irrelevant here because the helper never wrote anything).
- Still absent at rollback time 07:55:44 — i.e. > 3 min after the daemon restart.

## 6. Ground truth (what base/led SHOULD be) — manual CaptureActiveScreen

Owner of `org.kde.KWin.ScreenShot2`: `:1.93` (kwin_wayland, pid 4239). At
**2026-12-17T07:54:47+01:00**:
`busctl --user call :1.93 /org/kde/KWin/ScreenShot2 org.kde.KWin.ScreenShot2 CaptureActiveScreen a{sv}h 1 include-cursor b false 3`
→ reply `a{sv} 7 "format" u 16 "height" u 1440 "scale" d 1 "screen" s "DP-1" "stride" u 13760 "type" s "raw" "width" u 3440`,
fd-3 file 19 814 400 B (= stride×h). Python over w=3440 h=1440 stride=13760, BGRA→RGB swap,
sampled every 7th px:

| stripe | rows | avg RGB | hex |
|---|---|---|---|
| bottom 10 % | 1296..1439 | (29.6, 23.0, 25.5) | **#1e171a** |
| bottom 8 % | 1324..1439 | (33.0, 25.5, 27.9) | **#211a1c** |

Nonzero byte fraction (sampled): 15351/19875 = **0.7724** (DPMS on, real pixels — not a
black-backend issue). Expected `/controls/base/led` ≈ #1e–#21 class with brightness
~25–35; actual: **path absent**.

## 7. Journal checks (user journal)

Helper (`ds-ambilight.service`, PID 3596) since the daemon restart 07:52:21 — **2 lines total**:

```
gru 17 07:52:21 bazzite ds-ambilight[3596]: [WARN] ds-antilight: placement watcher: connection lost (Some(Protocol("connection closed by daemon"))); reconnecting
gru 17 07:52:23 bazzite ds-ambilight[3596]: [INFO] ds-antilight: placement watcher reconnected (hello+auth+resubscribe ok)
```

- `re-sending` / "control reconnected; re-sending N tracked value(s)" lines: **0**
- WARN count since restart: **1** (the placement watcher's, not a storm)
- non-DEBUG lines in the 2 min after restart (07:52:21–07:54:21): **2** (< 30 ✓)
- salon-deck.service since 07:52: **3 lines, 0 errors**: "ds unreachable (exit 6); writes
  dropped, probe in 4s" (07:52:21), "daemon restarted, resyncing the deck" +
  "resync: 5 device(s) re-applied" (07:52:25) → resynced without errors ✓

## 8. Verdict and root cause of the failed live test

**The key live test FAILED — but not because of the fix: the deployed DS-192 binary was
never loaded into the running helper.** Evidence:

1. The running helper executes the pre-DS-192 binary: `/proc/3596/exe` sha256
   c25b65f2… ("(deleted)"), which contains **0** occurrences of the DS-192 log string;
   the new build (7dcbb731…) contains it.
2. The helper process does not exit on a daemon restart (in-process DS-183 reconnect;
   empirically MainPID stayed 3596, NRestarts=0 across the 07:52 restart), so replacing
   the file on disk does not load it — only a restart of `ds-ambilight.service` would.
3. The verify authorization (standing rule + task step 3) forbids restarting
   `ds-ambilight.service`, so the resync line could not appear. What did appear is the exact DS-192
   bug symptom on the old binary: daemon restart wiped /controls and the helper never
   re-wrote the LED paths (> 3 min), leaving the device on its default rainbow.

The fix itself is green in code: 88/88 tests including e2be40a's real-daemon integration
test (kill daemon, respawn, same offer is re-written, /controls/base/led set again) and
the watchdog-reconnect unit tests.

## 9. Rollback (per task step 7 — done, no code touched)

- **07:55:44**: restored both backups via cp-to-.new + mv:
  - `target/release/ds-ambilight` ← `ds-antilight.pre-ds192-20261217` → sha256 **c25b65f2…** ✓
  - `/home/catwars/Applications/deckstack-0.1.0/bin/ds-daemon` ←
    `ds-daemon.pre-ds192-20261217` → sha256 **d8a9b536…** ✓
  (all .pre-* backups kept, incl. .pre-ds191-20261206)
- **07:55:48**: `systemctl --user restart deckstack.service` (the only sanctioned
  restart) → active/running, NRestarts=0, MainPID **1271134**, port **38435**,
  `/proc/1271134/exe` sha256 **d8a9b536…** = pre-test daemon binary ✓.
- Helper untouched throughout: MainPID 3596, exe c25b65f2… ✓.
  Helper journal across the rollback restart (same 2-line pattern, no writes):

```
gru 17 07:55:48 bazzite ds-ambilight[3596]: [WARN] ds-antilight: placement watcher: connection lost (Some(Protocol("connection closed by daemon"))); reconnecting
gru 17 07:55:50 bazzite ds-ambilight[3596]: [INFO] ds-antilight: placement watcher reconnected (hello+auth+resubscribe ok)
```
- `/controls` after the rollback restart: same three keys as pre-test (LED paths absent —
  the pre-existing old-binary bug state, unchanged by the rollback).

## 10. Recommendation to complete the live verification

Authorize ONE restart of `ds-ambilight.service` right after deploying the new helper binary (runbook
precedent: DS-173 ticket §5 "Restart ONLY the helper unit", DS-191 verification §2), then
repeat the `deckstack.service`-only restart. Expected with e2be40a loaded: within ~30–60 s
exactly one `control reconnected; re-sending ~19–20 tracked value(s)` line (3 knobs +
1 base + 15 keys + 1 dial), `/controls/base/led` ≈ #1e–#21 (cf. §6 ground truth),
`/controls/knobs/0/led` and `/controls/keys/0/brightness` present, no WARN storm
(non-DEBUG < 30 / 2 min). Redeploy is one command: `cargo build --release -p ds-ambilight` gives
sha256 7dcbb731… at `target/release/ds-ambilight`.

---

## DS-192 final live verification — 2026-12-17 08:14–08:24 CET — **PASS** (new helper binary loaded; resync after daemon restart proven live)

Authorization for this run: one restart of the helper user unit (`ds-ambilight.service`) plus one
`deckstack.service` restart (task steps 3 and 5). `salon-deck.service`, timers, stormguard
and watchdog units were NOT touched. All state checks were read-only (`ds get`); the verify
agent never wrote `/controls` paths. HEAD at verify time: `da16fc2` (e2be40a code + da16fc2
evidence of the blocked first attempt; `git pull --ff-only` → already up to date).

Naming note (as above): helper unit `ds-ambilight.service`, binary `target/release/ds-ambilight`, cargo
package `ds-ambilight`, journal prefix `ds-ambilight:`; daemon unit `deckstack.service` executing
`/home/catwars/Applications/deckstack-0.1.0/bin/ds-daemon`; `ds` CLI at
`/home/catwars/Applications/deckstack-0.1.0/bin/ds`.

### 1. Build + tests (08:14:12–08:16:01)

- `cargo test -p ds-ambilight` → **88 passed, 0 failed** (lib 78 in 1.74 s; integration
  `tests/vdev.rs` 10 in 48.00 s; doc-tests 0) — matches the expected 88, incl. e2be40a's
  real-daemon integration test (kill daemon, respawn, same offer re-written) and the
  watchdog-reconnect unit tests.
- `cargo build --release -p ds-ambilight` → `Finished release profile [optimized] in 4.59 s`
  (08:15:56→08:16:01).
  - build output sha256 **`0d169e993e1ffdd7617593bb1c95ba66fd531e0c71fe94bc402d84b42f2cae72`**
    (12 027 944 B); `strings … | grep -c 're-sending'` = **1** (fix present in the binary;
    the previously running binary contained 0).

### 2. Deploy helper ONLY (daemon binary untouched at this step)

- Backup taken at 08:14 **before** `cargo build`, while the on-disk binary still equalled
  the running exe: `cp -p target/release/ds-ambilight target/release/ds-antilight.pre-ds192b-20261217` → sha256
  **`c25b65f2083033ed7b4eb155814a48adbf99ba8c2b05e392dfe61fb9093c8474`** = `/proc/3596/exe`
  (the pre-DS-192 helper). All older `.pre-*` backups kept untouched.
- Install at **2026-12-17T08:16:06+01:00** via cp-to-.new + mv:
  `cp ds-ambilight ds-ambilight.ds192b-new && sync && mv ds-ambilight.ds192b-new ds-ambilight` → deployed sha256
  **0d169e99… == build sha** ✓.

### 3. Helper restart — the step the first attempt lacked — 08:16:13

- `systemctl --user restart ds-ambilight.service` rc=0 at **2026-12-17T08:16:13+01:00** →
  ActiveState=active SubState=running, **MainPID 1366977** (was 3596), **NRestarts=0**,
  ExecMainStartTimestamp 08:16:13; `/proc/1366977/exe` → `target/release/ds-ambilight` (no longer
  "(deleted)"), sha256 **0d169e99… == deployed build** ✓ — the DS-192 binary is now actually
  loaded into the running helper.

### 4. Recovery of the live symptom (pre-restart state: no `/controls/base/led`, no `/controls/knobs/*/led` — bug live)

- First poll at **08:16:25** (12 s after the helper restart): `/controls/base/led` =
  `brightness: 35, color: #342e2d, mode: static`; knobs 0/1/2 led = `#332928` / `#231d1b` /
  `#131212` (brightness 36); keys 0..14 brightness 35; dial brightness 35 — all recovered
  within ~30 s ✓.
- Ground truth via manual `CaptureActiveScreen` (owner `:1.93` kwin_wayland pid 4239;
  `busctl --user call :1.93 /org/kde/KWin/ScreenShot2 org.kde.KWin.ScreenShot2 CaptureActiveScreen a{sv}h 1 include-cursor b false 3 3><tmpfile>`;
  w=3440 h=1440 stride=13760 BGRA→RGB, every 7th px):
  - 08:16:30 — bottom 10 % (rows 1296..1439) avg RGB (46.7, 42.4, 41.5) = **#2e2a29**;
    bottom 8 % #312c2b; bottom 5 % #393233; nonzero fraction 1.0000 (DPMS on, real pixels).
  - 08:16:44 (tight compare) — GT bottom-10 % (46.9, 42.4, 41.4) = **#2e2a29** vs
    `/controls/base/led` **#342e2d** (52, 46, 45): per-channel Δ ≤ 5.1, same dark-warm
    class — ballpark match per channel, clearly not the rainbow default ✓.
  - 08:24:39 (final) — GT bottom-10 % (72.8, 70.1, 69.9) = #484645 vs base/led **#4c484a**
    (76, 72, 74): Δ ≤ 3.2 per channel ✓.

### 5. DS-192 test — daemon-only restart (helper NOT restarted)

- 08:17:24 daemon backup: `cp -p …/bin/ds-daemon …/bin/ds-daemon.pre-ds192b-20261217` (sha256 **d8a9b536…**);
  the daemon binary content was not changed by this verification (helper-only deploy).
- **2026-12-17T08:17:24+01:00** `systemctl --user restart deckstack.service` rc=0 → clean
  stop ("stopped cleanly (exit 0)", "state committed", 08:17:24.11–25.51), start 08:17:25.52;
  **MainPID 1370202**, active/running, **NRestarts=0**, `/proc/1370202/exe` sha256
  **d8a9b536… == on-disk binary** (one transient mid-exec read returned 336ff046…;
  re-measured twice, stable = d8a9b536…). Control socket listening 08:17:27.125 at
  **rev=71** (state rev carried over).
- Helper untouched by the daemon restart: MainPID still **1366977**, NRestarts=0, exe
  **0d169e99…** ✓ (in-process DS-183 reconnect).
- Wipe nuance (differs from the naive expectation and from the 07:24 incident): a *clean*
  `systemctl restart` commits `/run/user/1000/deckstack/state.json` (which contains
  `controls.base.led`) and the new daemon reloads it (rev=71 carried over), so
  `/controls/base/led` did **not** go absent on this clean restart — the first poll after
  socket-up (t=5 s, 08:17:30) already showed it. The wipe happens when the daemon starts
  without committed state (crash / reboot — `/run` is tmpfs), which is the 07:24 incident.
  DS-192 covers exactly that: after the socket close the helper re-sent all tracked values
  (resync line below), so even an empty daemon state is repopulated within ≤ 30 s.
- Timeline (poll every 5 s, 19 samples, 08:17:25 → 08:18:55):

  | t(s) | time | base/led | knobs/0/led | keys/0/brightness | dial/brightness |
  |---|---|---|---|---|---|
  | 0 | 08:17:25 | daemon unreachable (socket down mid-restart, exit 6) | — same — | — same — | — same — |
  | 5..55 | 08:17:30–08:18:20 | #342e2d b35 (every sample) | #332928 b36 (every sample) | 35 | 35 |
  | 60..85 | 08:18:25–08:18:50 | #4e4969 b44 (screen content changed) | #513c5d b46 | 45 | 45 |
  | 90 | 08:18:55 | #352f2d b35 | #342a28 b37 | 35 | 35 |

  No sample with an absent LED path after socket-up; values track the screen content.
- Resync (the DS-192 event): the daemon close reached the helper at 08:17:25.517
  (`[WARN] ds-ambilight: placement watcher: connection lost (Some(Protocol("connection closed by daemon"))); reconnecting`);
  the writer's control socket reconnected at **08:17:47.550146** (DS-183 watchdog, ≤ 30 s
  after the last round-trip) and logged exactly one line for that event:

  `gru 17 08:17:47.550146 bazzite ds-ambilight[1366977]: [INFO] ds-ambilight: control reconnected; re-sending 20 tracked value(s)`

  (20 = 1 base led + 3 knob leds + 15 keys brightness + 1 dial brightness.) After it,
  `/controls/base/led`, `/controls/knobs/0/led`, `/controls/keys/0/brightness` and
  `/controls/dial/brightness` were present with correct screen-derived values at every poll.

### 6. Journal hygiene (helper unit, 2 min after the daemon restart: 08:17:25 → 08:19:25.6)

- total lines **5**, non-DEBUG **5** (< 30 ✓), DEBUG **0**, **WARN 1** (≤ 2 ✓ — the
  placement-watcher connection-lost line), resync lines **3** in the window — exactly one
  per control-reconnect event: 08:17:47.550 (the post-restart reconnect), 08:18:18.850,
  08:19:24.250. The latter two are the pre-existing DS-183 idle watchdog
  (`WATCHDOG = 30 s` in writer.rs, present already before e2be40a) proactively reconnecting
  while the screen was static (no write round-trip for 30 s); each such reconnect now also
  emits the single resync line and re-sends the 20 values once. No per-value logging, no
  storm: 1 line per event, 20 writes per ~31 s ≈ 0.65 writes/s « write_cap 10/s.

### 7. Stability (DS-190)

- 10 samples of `/controls/base/led` every 3 s, 08:22:28 → 08:22:55: present **10/10**;
  tracked screen content (#474240 b41 at 08:22:28 → #4f4845 b43 from 08:22:31 on, then
  steady); no flicker, no absences ✓.

### 8. Verdict

**PASS.** The previously blocked step — loading the new helper binary via the one
authorized `ds-ambilight.service` restart — unblocked the live test: with e2be40a loaded, the
daemon-only restart closed the helper's control socket, the helper reconnected and
re-sent all 20 tracked values exactly once (single info line), `/controls/base/led`,
`/controls/knobs/*/led` and the brightness paths stayed present and screen-accurate
throughout, journal hygiene is within limits, and there is no flicker. Rollback (task
step 8) was not needed: the deployed helper (sha256 0d169e99…, PID 1366977) stays live;
the daemon binary remains d8a9b536… with backup `ds-daemon.pre-ds192b-20261217` kept; helper backup `ds-antilight.pre-ds192b-20261217`
kept alongside the older `.pre-*` files.
