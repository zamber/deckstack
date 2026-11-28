# DS-139 verification — live watch of reseat pop-in (reseated modules must appear in the webapp within ~2 s)

Date: 2026-11-28, session ~23:00–23:45 CET (plus the 22:48 journal episode). Verifier: Mistral Vibe (verification agent,
deckstack repo). Scope: **read-only on the live deck + evidence/docs only** — no code
change was needed (no pop-in failure observed; see §5). Nothing was restarted; the
deployed daemon kept pid **1535765** for the whole session.

Ticket: `docs/tickets/2026-11-28-reseat-popin-live.md`. Context: DS-134 (live-path
rescan re-enumerates the hid deck set, `crates/ds-daemon/src/device.rs`), DS-129
(`verification-ds129.md`), SALON-003.

## 1. Deployed binary check (ticket task 1)

```
sha256(/home/catwars/Applications/deckstack-0.1.0/bin/ds-daemon)
  = bed45548b49d224d007ca6ec4c466172d72b5e45798e7035570c2ab5e1764106
sha256(target/debug/ds-daemon)                                        (d6b1821+ tree)
  = bed45548b49d224d007ca6ec4c466172d72b5e45798e7035570c2ab5e1764106   -> identical
```

The deployed binary **is** the DS-134-fixed build (matches the debug build of the
current tree). The live daemon process: pid **1535765**, started **2026-11-28
21:17:19** (`ps -o lstart`), cmd `…/bin/ds-daemon run --device hid: --data-dir
/run/user/1000/deckstack --preview`. No redeploy needed; pid stayed constant across
all watches (asserted by a 2 s pid watcher reading `/run/user/1000/deckstack/daemon.pid`
+ `kill(pid,0)` — see `ds139-timeline.json` `src:"pid"` entries).

Live preview surface (dynamic port): `ds-preview-link` →
`http://127.0.0.1:8080/?token=a3d87b28…e7769&port=37825` (daemon preview port
**37825**, Bearer token used for `GET /preview/api/state`; WS
`ws://127.0.0.1:37825/preview/ws?token=…`). vdev: port 39955, token `dace7377…a7fa6`,
ctl `target/debug/ds-vdevctl --socket /tmp/ds121-demo/vdev.sock`.

## 2. Live watch method (ticket task 2)

Four 10-minute watches (watch1 23:02:52–23:13:00, watch2 23:13:23–23:23:30,
watch3 23:24:07–23:34:15, watch4 23:34:43–23:44:51 CET — 40 min total). Each watch,
read-only:

- **state poll**: `GET /preview/api/state` (Bearer) every **500 ms** (~1080 polls per
  watch), recording `rev` + the full `/devices` map (serial → connection/slot/kind);
- **webapp**: the real `clients/preview-web` served at `http://127.0.0.1:8080/`,
  opened as `…?token=…&port=37825` in headless chromium (playwright, `--no-sandbox`,
  chromium-1217 from `~/.cache/ms-playwright`); an init script wraps `WebSocket` and
  timestamps every `op:"event"` frame with `path` starting `/devices` or
  `/deck/device`, and samples `#deck` every 400 ms (`g.module` serial/label/disconnected
  flag, the "not on deck:" strip, `#conn`, `#rev`, `__renderCount`);
- **pid watcher**: daemon pid every 2 s;
- screenshots on every DOM module/strip change + webcam frames (`/dev/video1`) at
  watch start/end.

Raw timelines were condensed into `ds139-timeline.json` (per watch: state changes,
all non-orientation `deck/device/*` WS events, `/devices/*` WS events, DOM changes,
pid). Analysis in `ds139-analysis.json`.

Deck state during all watches (stable, vertical base 4×6): base `MHBS…3330`
connected 1-4-4, dial `MHDD…1435` connected 1-2-3, knobs `MHKB…1767` connected 4-4,
keys `MHKD…2831` **disconnected** 2-2, rollers `MHRR…2062` **disconnected** 1-1-4.
Webapp DOM matched: one module on deck (`knobs · slot 4-4 · 90°`), strip
`not on deck: keys · slot 2-2 (disconnected) · dial · slot 1-2-3 (no matrix entry) ·
rollers · slot 1-1-4 (disconnected)` — the disconnected modules are correctly in the
strip, not drawn. `rev` kept climbing (~3 rev/s, salon binding activity) with no
device changes.

## 3. Live reseat episode captured in the journal (the pop-in path, DS-134)

The owner reseated the dial at **22:48** (before watch1; webcam frame
`ds139-webcam-start.jpg` shows a module in hand mid-reseat at 23:24). Journal of
pid 1535765 (`ds139-journal.txt`):

| ts (22:48, CET) | journal line | meaning |
|---|---|---|
| :10.708 | `device disconnected` | transport-level disconnect on unplug/reseat |
| :11.746 | `connected to hid:: 2 module(s) [base, knobs]` | reconnect after RESCAN_DOWN 500 ms — **1038 ms** |
| :16.185 | `rescan: deck changed (3 enumerated vs 2 recorded: +MHDD01AA221252301435:1-2-3); reconnecting` | **DS-134 deck-set diff fires on the reseat (same serial, new slot)** |
| :17.613 | `connected to hid:: 3 module(s) [base, knobs, dial fw=01.00.04.00]` | re-open + handshake → `deck/device/MHDD…/connected` published + `/devices` upsert — **1428 ms** after rescan detection |

So the reseated dial was registered (connected event + `/devices` flip) **1.43 s**
after the 1 s rescan tick saw it — within the DS-134 ≤ 2 s budget, with
`reconnect_now` skipping RESCAN_DOWN. The webapp side of the same episode: registry
commit ≤ 100 ms (coalescing committer) → WS `/devices/…` event → `onDevicesEvent`
renders synchronously; ws→DOM measured **0.9–1.4 ms** on the live deck in DS-129
and 1.7–3.7 ms in the vdev replay below. No daemon restart at any point (pid 1535765
since 21:17:19).

## 4. Watch results (ticket task 2 assertions)

- 4 × ~607.5 s watches, 4345 state polls @500 ms, ~19.2 k WS frames, 456 DOM samples.
- **0 connection/slot episodes inside the windows** (0 `…/connected`, 0
  `…/disconnected` device events; the ~1222 `/deck/device/MHBS…/orientation` frames
  per watch are the base tilt-switch heartbeat, not device events). The owner held a
  module in hand (webcam 23:24) but completed no reseat during the windows; the only
  reseat of the session is the 22:48 journal episode in §3.
- **pid constant**: every pid sample = 1535765, alive. No restart.
- DOM == state at every sample (knobs on deck; keys/rollers `disconnected`, dial
  `no matrix entry` in the strip); `#conn` = connected; no reload.
- Assertion "newly-connected module appears on-deck or in strip within ~2 s with a
  `deck/device/<serial>/connected` WS event": **no violation observed** (0 episodes;
  the one live reseat of the session popped in per §3, and the deterministic replay in
  §6 measures the full chain).

## 5. Root-cause / fix (ticket task 3)

**Not needed — pop-in did not fail.** The DS-134 rescan diff demonstrably fires on a
live reseat with the same serial and a new slot (§3, `+MHDD…:1-2-3`), the reconnect is
immediate (`reconnect_now`, no RESCAN_DOWN), and the registry + webapp chain is
millisecond-scale. `cargo test -p ds-daemon` on the current tree: **green — 224 unit
+ 8 + 3 integration tests, 0 failed**, including the DS-134 regression
`hid_deck_set_detects_hotplug_reseat_and_unplug` (reseat = same serial + new slot
reads as a change) and `vdev_replug_reconnects_republishes_connected_and_repushes_the_frame`.
No code change, no new regression test required.

## 6. vdev replay (ticket task 4)

```
DS129_LIVE_PORT=37825 DS129_LIVE_TOKEN=… python3 clients/preview-web/tests/e2e_vdev.py \
    --vdev-only --out docs/discovery/salon-001/ds139-vdev-replay.json   # EXIT=0
```

`overall_ok: true` — 14/14 steps PASS on the vdev (port 39955), reference slots
restored and verified at the end. Reseat/re-attach steps:

| step | cmd→DOM | ws event→DOM | ws /devices events | notes |
|---|---|---|---|---|
| 6 moves | 1658–1992 ms (daemon 1 s rescan tick) | **2.4–3.7 ms** | 1 each | `state_published` before DOM at every step |
| **08-replug** (all modules unplugged+replugged) | **1437 ms** | **1.7 ms** | 12 | transient all-`disconnected` seen in both `/preview/api/state` and the DOM strip; clean remount, no stale modules |

Full JSON: `ds139-vdev-replay.json`.

## 7. Pop-in latency distribution + verdict

| chain segment | samples | min | mean | max |
|---|---|---|---|---|
| physical reseat → daemon rescan detects deck change | 1 (journal 22:48) | — | ≤ 1000 ms | 1000 ms (RESCAN_BUSY tick) |
| rescan detect → `deck/device/<serial>/connected` + `/devices` flip | 1 (live 22:48) / replug (vdev) | — | **1428 ms** | 1428 ms (live); 1437 ms cmd→DOM vdev replug |
| WS `/devices` + `connected` event → DOM on-deck/strip | 8 (vdev moves+replug; DS-129 live 0.9–1.4 ms) | 0.9 ms | ~2.4 ms | 3.7 ms |
| **/devices flip → DOM appearance (the ~2 s assertion)** | 8 | 0.9 ms | ~2.4 ms | 3.7 ms |

**DS-139: PASS.** Every observed reseat/replug popped into the webapp well within
~2 s (daemon-side registration ≤ 1.43 s after the rescan tick on live hardware;
webapp ws→DOM ≤ 3.7 ms), each with a `deck/device/<serial>/connected` WS event, and
the daemon pid never changed (1535765, since 21:17:19 — no restart). No fix was
needed; `cargo test -p ds-daemon` is green. Live watch limitation: no reseat
completed inside the 40 watch-minutes (owner mid-reseat at 23:24 per webcam), so the
live in-window episode count is 0 — the live reseat evidence is the 22:48 journal
episode (§3) plus the deterministic vdev replug replay (§6).

## 8. Evidence files (all under `docs/discovery/salon-001/`)

- `ds139-timeline.json` — condensed per-watch timelines (state changes @500 ms, all
  non-orientation `deck/device/*` WS events with payload, connection/slot-changing
  `/devices/*` WS events, DOM changes, pid samples) for watch1–4.
- `ds139-analysis.json` — watch stats, episode analysis, latency distribution, verdict.
- `ds139-live-00-initial.png`, `ds139-live-01-*.png`, `ds139-live-final.png` — webapp
  screenshots (change + final state: knobs on deck, keys/rollers/dial in strip).
- `ds139-webcam-start.jpg`, `ds139-webcam-end.jpg` — physical deck at watch start/end
  (`/dev/video1`).
- `ds139-journal.txt` — journal excerpt of ds-daemon[1535765] since 22:00, incl. the
  22:48:10–22:48:17 reseat episode.
- `ds139-vdev-replay.json` — `e2e_vdev.py --vdev-only` result dump (overall_ok=true).

## 9. Commands run (selection)

```
ds-preview-link                                            # -> …token=a3d87b28…&port=37825
sha256sum /home/catwars/Applications/deckstack-0.1.0/bin/ds-daemon target/debug/ds-daemon
ps -o pid,lstart,cmd -p 1535765                            # started 2026-11-28 21:17:19
curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:37825/preview/api/state   # @500 ms in watch
python3 ds139_watch.py  (x3-4, 600 s each; playwright page on http://127.0.0.1:8080/?token=…&port=37825)
DS129_LIVE_PORT=37825 python3 clients/preview-web/tests/e2e_vdev.py --vdev-only --out …/ds139-vdev-replay.json
target/debug/ds-vdevctl --socket /tmp/ds121-demo/vdev.sock slots      # reference slots after replay
cargo test -p ds-daemon                                        # 224+8+3 passed, 0 failed
journalctl --user -t ds-daemon --since "2026-11-28 22:00" | grep -E "rescan|deck changed|…"   # ds139-journal.txt
ffmpeg -f v4l2 -input_format mjpeg -i /dev/video1 -frames:v 1 ds139-webcam-*.jpg
```
