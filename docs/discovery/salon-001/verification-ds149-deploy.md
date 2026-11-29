# DS-149 live deploy verification — placement API on `hid:` (release build)

Date: 2026-11-29 (13:16–13:30 CET). Verifier: Mistral Vibe. Ticket:
`docs/tickets/2026-11-29-placement-daemon-owned.md`. This document records the
deployment of the DS-149 daemon to the live deck and the read-only verification of the
new placement API. **No hardware was reseated and no state was written**; all checks
were reads (CLI `ds get`/`ds status`, HTTP `GET /preview/api/state`, WebSocket
subscriptions, one read-only `frame` op, one camera frame).

## 1. What was deployed

- Source: deckstack repo, branch `main`, HEAD **`ae507fd59dbaad3513864d9760e06bdcae8e7f66`**
  ("DS-149: placement solved in the daemon (ds-device), exposed via /devices +
  deck/device/<serial>/placement").
- Build: `cargo build --release -p ds-daemon -p ds` from that HEAD — finished OK
  (53 s). Pre-deploy gate: `cargo test -p ds-device -p ds-daemon placement` — all green
  (5 placement tests passed across the two crates).
- Binaries copied into `/home/catwars/Applications/deckstack-0.1.0/bin/` (atomic
  `cp` to `.new` + `mv`, because the running binary was text-file-busy):
  - `ds-daemon` — sha256 `abc3de4e9046d02a799886eebf91f241938ce01764bb3e2d1630fc792351b4d5`,
    identical to `target/release/ds-daemon` (verified by sha256sum, count=2);
  - `ds` — 10274824 bytes.
- Backup kept: `ds-daemon.pre-ds149-20261129` (17679320 bytes, the previous binary);
  all earlier backups (`pre-release-20261129-0216`, `pre-ds112-20261128`, `pre-drainfix`,
  `pre-hidfix`) left in place.
- Restart: `systemctl --user restart deckstack.service` (this unit only) at
  **2026-11-29 13:16:14 CET**.

## 2. Service health after restart

- `systemctl --user show deckstack.service`: `ActiveState=active`, `SubState=running`,
  `MainPID=2462057`, **`NRestarts=0`** — no crash loop; no restore of the backup was
  needed.
- `/run/user/1000/deckstack/http.port` → **33269** (preview HTTP port, dynamic);
  `/run/user/1000/deckstack/token` → read (Bearer token, value starts `a3d87b28…`).
- `ds-preview-link` →
  `http://127.0.0.1:8080/?token=a3d87b28ecc5b43ec8bba391d08d1e74ca0d0ebf7328915696331a7d738e7769&port=33269`
- `ds status` (new `ds` binary against the new daemon): `ok running pid=2462057
  rev=1452583 device=hid: socket=/run/user/1000/deckstack/daemon.sock client=ds/0.1.0`.
- journal since restart: normal operation, e.g. `input from Base (MHBS01AA461251603330):
  Orientation(Horizontal)` and repeated `pushed Image { target: Panel, source: File … }`
  (frame plane active).

## 3. DS-149 API verification (read-only)

### 3.1 `/preview/api/state` — `/devices` carries solved placement

`GET http://127.0.0.1:33269/preview/api/state` with `Authorization: Bearer <token>` →
HTTP 200, `{rev, controls, bindings, plugins, devices}`. Sample entries (live):

```json
"3-2_4_2_1_0": {"kind":"rollers","slot":"4-2","connection":"connected",
  "placement":{"base":"horizontal","col":2,"row":3,"rot":90,"grid":{"cols":6,"rows":4}}},
"3-2_4_4_1_0": {"kind":"knobs","slot":"4-4","connection":"connected",
  "placement":{"base":"horizontal","col":0,"row":2,"rot":180,"grid":{"cols":6,"rows":4}}},
"MHBS01AA461251603330": {"kind":"m0-base","slot":"1-4-4","connection":"connected",
  "placement":null,"placement_reason":"base"},
"MHDD01AA221252301435": {"kind":"dial","slot":"1-2-3",
  "placement":{"base":"horizontal","col":0,"row":0,"rot":0,"grid":{"cols":6,"rows":4}}},
"MHKD15AA431251602831": {"kind":"keys","slot":"1-3-2",
  "placement":{"base":"horizontal","col":2,"row":0,"rot":0,"grid":{"cols":6,"rows":4}}}
```

Same values via the control socket: `ds get /devices` (rev 1453038).

**Cross-check against the golden solver** (`tools/placement_solver.py`,
`connector_semantics=True`, matrix `crates/ds-device/assets/placement-matrix.json` —
byte-identical to `docs/discovery/salon-001/placement-matrix.json`, 135 entries):

| module | golden solver | live daemon `/devices` | match |
|---|---|---|---|
| rollers@4-2 | col 2, row 3, rot 90 | col 2, row 3, rot 90 | ✓ |
| knobs@4-4 | col 0, row 2, rot 180 | col 0, row 2, rot 180 | ✓ |
| dial@1-2-3 | col 0, row 0, rot 0 | col 0, row 0, rot 0 | ✓ |
| keys@1-3-2 | col 2, row 0, rot 0 | col 2, row 0, rot 0 | ✓ |
| base (m0-base) | n/a | `placement: null, placement_reason: "base"` | ✓ per contract §9 |

### 3.2 `/preview/ws` — `deck/device/<serial>/placement` topic events + `/devices` state events

Raw WS client (handshake `GET /preview/ws?token=<token>`, 101 Switching Protocols),
subscribed `/deck/device/*`, `/devices`, `/controls`, `/telemetry/*`. `preview.hello`
advertises `deck/device/<serial>/{connected,disconnected,orientation,moved,placement}`.
Captured live (13:18:57 and again on every base-orientation rescan, e.g. 13:22:28):

```json
{"op":"event","topic":"deck/device/MHBS01AA461251603330/placement",
 "path":"/deck/device/MHBS01AA461251603330/placement",
 "payload":{"kind":"m0-base","placement":null,"reason":"base","slot":"1-4-4"},"ts_ms":1795954948871}
{"op":"event","path":"/devices/MHKD15AA431251602831","rev":1452587,
 "value":{"kind":"keys","slot":"1-3-2","connection":"connected",
  "placement":{"base":"horizontal","col":2,"row":0,"rot":0,"grid":{"cols":6,"rows":4}}, …}}
```

The base's orientation heartbeat (feature `0x35` re-read) triggers a rescan that
re-solves the whole deck: every `/devices/<serial>` state event carries the `placement`
object and the base re-publishes its `placement` topic event. Module `placement` topic
events fire on connected/moved/orientation/change (the owner did not rotate a module
during the watch window, so only the base's topic event was observed live; module
connect/move/orientation placement events are covered by the vdev e2e,
`clients/preview-web/tests/e2e_vdev.py --vdev-only`).

### 3.3 `/controls` and the frame plane still work

- `ds get /controls` → live values (base led `{brightness:33,color:"#2b282c",mode:
  "static"}`, knobs led, keys/dial brightness, `panel.image = {"kind":"file","path":
  "/var/home/catwars/.local/state/salon-deck/panel.png"}`); `/controls/panel/image`
  state events streamed live on `/preview/ws` (rev 1450236…1450254) while the salon
  app re-pushed the panel.
- Frame plane, one read-only frame op over `/preview/ws`:
  `{"op":"frame","target":"keys"}` → `{"op":"preview.frame","target":"keys",
  "sha256":"2b95c0ceb4b96d74…","encoding":"base64","data":…}` — **19440 JPEG bytes**
  decoded; `{"op":"frame","target":"dial"}` → `{"data":null,"sha256":null,...}`;
  `{"op":"ping"}` → `{"pong":true}`. Journal shows the panel pushes going through the
  frame service (`pushed Image { target: Panel … }`). `ds stream stats keys` routes
  correctly and answers with a typed `E_PATH /telemetry/streams` while no DSF1 stream
  session is open (the salon app is on state-push, not stream-push, right now).

## 4. Camera context

One frame from `/dev/video1` (`ffmpeg -f v4l2 -input_format mjpeg -i /dev/video1
-frames:v 1`) at 13:19 → saved as `verification-ds149-deploy-cam.jpg` (keys module with
labels, faders at right, knobs with green LED rings bottom right, dial bottom left).
Context only; no hardware was touched.

## 5. Anomalies / notes

- The two *stale* `/devices` entries with pre-restart serials
  (`MHKB03AA221252301767`, `MHRR02AA411251602062`, both `disconnected` since rev
  883552/883572) carry no `placement`/`placement_reason` keys — they predate DS-149 and
  have had no lifecycle event since; per `crates/ds-daemon/src/device.rs:1498` a
  disconnect processed by the DS-149 daemon writes `placement: null` +
  `placement_reason: "disconnected"`. Not a defect of the deployed build; observed
  as-is.
- Base orientation rescan republishes the base `placement` topic event and rewrites all
  `/devices` entries every few seconds (heartbeat read of `0x35`) — chatter, but
  consistent with the contract ("republished on … orientation change"); module topic
  events fire on actual change.
- Preview port changed across daemon restarts during the day (39995 → 41195 → 33269);
  `ds-preview-link` always reads the current `http.port` — used throughout.
- Rollback path not needed (`NRestarts=0`); backup remains at
  `ds-daemon.pre-ds149-20261129` should a rollback ever be required.
