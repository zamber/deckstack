# DS-191 verification — live deploy: KWin `CaptureActiveScreen` default + blacklist fallthrough

Ticket: `docs/tickets/2026-12-06-kwin-capture-black-backend-fallthrough.md`.
Implemented by `ff605307983fa6a6a5c0039a81c611bad44bd108` (ticket-status `ac22f56`);
both confirmed ancestors of `origin/main` HEAD at deploy time
(`git merge-base --is-ancestor ff60530 HEAD` → yes, HEAD `ac22f5674005cf29def548e9db4636ce11c8b6dc`).
Date: 2026-12-06, 20:03–20:16 CET. Verify agent: read-only `ds get` only; no LED writes,
no code changes, only `ds-antilight.service` (unit name bytes: `ds-antilight.service`,
crate/bin `ds-antilight`; log prefix `ds-antilight`) restarted.

## 1. Build + tests (run by the verify agent)

- `cargo test -p ds-antilight` → package is `ds-antilight`: **74 + 10 = 84 passed, 0 failed**
  (unit 74/74 in 1.73 s; integration 10/10 in 48.04 s). Matches the implementer's 84/84.
- `cargo build --release -p ds-antilight` → OK.
  `target/release/ds-antilight` sha256 **`c25b65f2083033ed7b4eb155814a48adbf99ba8c2b05e392dfe61fb9093c8474`**.

## 2. Deploy (live path confirmed via `systemctl --user cat`, NOT the Applications dir)

- The unit runs **`ExecStart=/var/home/catwars/repos/deckstack/target/release/ds-antilight
  --config /var/home/catwars/repos/salon-deck-ports/salon-002-ds112-port/config/ambilight.json`**
  (confirmed with `systemctl --user cat ds-antilight.service` and `/proc/<pid>/exe`).
  `/home/catwars/Applications/deckstack-0.1.0/bin/` contains no ambilight binary at all
  (only `ds`, `ds-daemon` + `.pre-*` backups, `ds-focus`, `ds-mcp`, `ds-vdev*`), so the live
  location is the repo `target/release` path; deployed there.
- Pre-deploy running binary (PID 1728957, started 19:22:37, flap-looping) had sha256
  **`aea113f81324876065f9b68f01b089b51aab5d6a8cff3197451cbf23c5cda226`**, 0 occurrences of
  `CaptureActiveScreen` in `strings` → pre-DS-191 build. Backed up from
  `/proc/1728957/exe` to **`target/release/ds-antilight.pre-ds191-20261206`**
  (sha256 verified identical; no older `.pre-*` files existed next to this binary, none removed).
- Install: `cp ds-antilight ds-antilight.ds191-new && sync && mv ds-antilight.ds191-new ds-antilight`
  at **2026-12-06T20:05:57+01:00** (rename = text-file-busy-safe).
  Post-install sha256 of the live path = `c25b65f2…c8474` == build output ✓.
- `systemctl --user restart ds-antilight.service` ONLY, at **2026-12-06T20:06:00+01:00**.
  No other unit touched (deckstack.service, salon-deck.service, timers untouched).
- Post-restart: `ActiveState=active SubState=running ExecMainStatus=0 NRestarts=0`,
  PID **2029694**, `ExecMainStartTimestamp=Sun 2026-12-06 20:06:00 CET`,
  `/proc/2029694/exe → /var/home/catwars/repos/deckstack/target/release/ds-antilight`
  (not "(deleted)"), sha256 of running exe = `c25b65f2…c8474` == deployed ✓.
  Still active/running with NRestarts=0 at 20:16:07.

## 3. Journal verdict (user unit `ds-antilight.service`, new PID 2029694, since 20:06:00)

10 lines total. Excerpt:

```
20:06:00 [INFO] ds-antilight: screen backend candidate: kwin-screenshot
20:06:00 [INFO] ds-antilight 0.1.0 starting: source=Screen poll=10Hz writer=20Hz targets=["screen"] write_cap=10/s
20:06:00 [INFO] ds-antilight: config reloaded from …/salon-002-ds112-port/config/ambilight.json (4 assignment(s))
20:06:01 [WARN] ds-antilight: 5 consecutive all-black stripe frames on kwin-screenshot; blacklisting it for 300s
20:06:01 [INFO] ds-antilight: no unblacklisted screen backend left; re-probing every 10s
20:06:01 [WARN] ds-antilight: no frame for target screen
20:06:01 [WARN] ds-antilight: all screen backends blacklisted; retrying every 10s until one expires
20:11:03 [INFO] ds-antilight: screen backend candidate: kwin-screenshot
20:11:03 [INFO] ds-antilight: screen backend found: kwin-screenshot; re-probing stops
20:11:03 [INFO] ds-antilight: frame back for target screen
```

- `screen backend found: kwin-screenshot; re-probing stops` → **exactly 1** since restart
  (vs. the old binary's flap: 481 WARN + repeated "found" lines per 2 min before deploy;
  baseline last-2-min at 20:05:34 = 581 lines / 481 WARN).
- WARN in last 2 min (20:14–20:16): **0** (required ≤ 2). Journal lines in last 2 min: **0**
  (required < 30). Lines since recovery 20:11:00 → 20:16:07 (~5 min): **0** — no storm, no flap.
- The 3 WARNs at 20:06:01 are the single rate-limited black-streak event + its two
  transition lines, fired because the monitor was DPMS-off at that moment (see §5) —
  the new code blacklisted kwin-screenshot for 300 s, reported all-blacklisted once,
  and re-probed only every 10 s instead of tearing down per streak (~1 Hz before).

## 4. Base LED samples (read-only `ds get /controls/base/led`, every 3 s, 20:14:00–20:14:27)

| time (CET) | base led | dial brightness |
|---|---|---|
| 20:14:00 … 20:14:27 (10 samples) | `color: #282326, brightness: 31` (stable) | 30 (one sample 35 — it moved with content) |
| 20:15:44 | `color: #282327, brightness: 31` | 30; keys 0–14 brightness 30; knobs `#372c2c`/`#1d181a` brightness 35 |

Pre-deploy the LED was stuck at `#010102`/`#020202`-class black with brightness pinned 20.
After recovery all controls are off the pinned 20 and non-black: base #282327/31,
dial 30, keys 30, knobs 35. Values changed between 20:11 (#1f1d22) and 20:14 (#282326) —
they track screen content.

## 5. Ground truth — manual `CaptureActiveScreen` vs base LED at the same moment

Manual call (owner `:1.122` = unique owner of `org.kde.KWin.ScreenShot2`):
`busctl --user call :1.122 /org/kde/KWin/ScreenShot2 org.kde.KWin.ScreenShot2 CaptureActiveScreen a{sv}h 1 include-cursor b false 3`
with fd 3 → temp file, polled until full. Reply at 20:14:12:
`a{sv} 7 "format" u 16 "height" u 1440 "scale" d 1 "screen" s "DP-1" "stride" u 13760 "type" s "raw" "width" u 3440`,
file 19 814 400 B (= stride×h). Python over w=3440,h=1440,stride=13760, BGRA→RGB swap
(`[p2,p1,p0]`), bottom 10 %:

| shot time (CET) | bottom-10 % stripe avg RGB | as hex | base LED `ds get` at same moment |
|---|---|---|---|
| 20:09:33 (right after wake) | (32.4, 29.4, 33.2) | #201d21 | #1f1d22 at 20:11:03 recovery |
| 20:14:12 | (34.9, 29.2, 29.9) | #221d1d | **#282326** at 20:14:12 |

Same ballpark per channel (Δ ≤ ~8/255; the helper uses the bottom 8 % stripe plus
hue/luminance processing, so exact equality is not expected) and clearly **not black
while the stripe is not black** (stripe rel. luminance ≈ 0.119 vs BLACK_LUM 0.01;
LED brightness 31). Nonzero byte fraction of the 20:09 shot: 17552/19875 = 0.883.

**DPMS finding (root cause of the 20:06 black window):** at 20:07–20:09
`/sys/class/drm/card1-DP-1/dpms` = **Off** and all three methods — `CaptureWorkspace`,
`CaptureActiveScreen`, `CaptureScreen "DP-1"` — returned complete 19 814 400 B buffers
with nonzero fraction **0.0000** (0/19875 sampled). So the all-black frames at service
start were the powered-off monitor, not a KWin-method regression: `CaptureActiveScreen`
returns real pixels whenever DPMS is On (also matches the parent's 19:38 measurement,
stripe ≈ (34,28,28)). The screen was woken at 20:09 with one synthetic mouse move
(`ydotool`; `ydotoold` started for this and stopped afterwards); DPMS then read **On**
and captures returned real pixels. At the 300 s blacklist expiry the helper re-probed
kwin-screenshot (20:11:03), found it non-black, logged the single `screen backend found`
line and resumed driving the LEDs.

## 6. Private black-backend simulation (no live state touched)

Private instance of the new binary against a **private mock daemon** (python NDJSON mock on
`/tmp/ds191-private/daemon.sock`, own token + own `ambilight.json` with
`screen.black_ticks=5, reprobe_secs=3, blacklist_secs=60`), black frames injected via
`DS_AMBILIGHT_SCREEN_CMD='while :; do head -c 1536 /dev/zero; sleep 0.2; done'`
+ `DS_AMBILIGHT_SCREEN_GEOM=64x8` (frame_bytes = 64·8·3 = 1536), `--duration 75`:

- **New binary (c25b65f2…), 75 s: 13 log lines total, 2 black-streak WARNs ~61 s apart**
  (≤ 1 per 60 s per backend ✓). Sequence: `screen backend candidate: test-hook` →
  WARN `5 consecutive all-black stripe frames on test-hook; blacklisting it for 60s` →
  `no unblacklisted screen backend left; re-probing every 3s` → `no frame for target screen` →
  `all screen backends blacklisted; retrying every 3s until one expires` (once per window) →
  at ~61 s (blacklist expiry) candidate restarts → second rate-limited WARN → blacklisted again.
  It reports all-blacklisted / advances instead of looping the same backend; exit 0.
- **Old binary (aea113f8…, the `.pre-ds191` backup), same hook, `--duration 20`: 82 log lines,
  41 WARN, of which 20 black-streak WARNs ("tearing down and re-probing") and 19 false
  `screen backend found: test-hook; re-probing stops` on black frames** — the pre-DS-191 flap
  loop (~1 cycle per 3 s at 5 Hz poll) vs the new binary's 2 WARNs in 75 s.
- The live daemon socket was never used by the private runs (own `--socket`/`--token-file`/
  `--config`); the mock was stopped and all private processes reaped afterwards
  (`tools.process.list` → none running). `--once` exists but is a single tick (too short for
  a 5-frame streak), so `--duration` + private socket was used.

## 7. Log volume summary

| window | lines | WARN |
|---|---|---|
| before deploy, last 2 min (old binary, 20:05:34) | 581 | 481 |
| since restart 20:06:00 (new binary, 10 min) | 10 | 3 (all in the first 1 s, DPMS-off window) |
| last 2 min at 20:16 (new binary) | **0** | **0** |
| post-recovery 20:11:00–20:16:07 | 0 | 0 |

## 8. Notes / discrepancies reported (no code changed)

- Task text said the live binary is `/home/catwars/Applications/deckstack-0.1.0/bin/ds-antilight`;
  the unit actually runs the repo `target/release/ds-antilight` (see §2) — deployed there.
- The all-black frames at 20:06:00 were environmental (DPMS off), not a code bug: with DPMS On,
  `CaptureActiveScreen` returns real pixels and the helper recovered by itself at the blacklist
  expiry (20:11:03) with exactly one `screen backend found` line. No bug found in ff60530.
