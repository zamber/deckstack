# DS-157 daemon redeploy verification — deterministic placement live on `hid:`

Date: 2026-11-29 (14:32–14:36 CET). Verifier: Mistral Vibe. Task: redeploy the live
daemon from main HEAD `4ec89b1` (DS-157 determinism fix) and verify read-only.
**No hardware was reseated and no state was written by the verifier**; the owner was
physically rotating modules during the run (connect/disconnect churn observed and
watched, never touched). All checks were reads: CLI `ds get`/`ds status`, HTTP
`GET /preview/api/state`, WebSocket subscriptions, one read-only `frame` op, camera.

## 1. What was deployed

- Source: branch `main`, HEAD **`4ec89b1f1394563c109d2b2a0f4b76d32742d127`**
  ("DS-157 + DS-155 (remainder): deterministic placement input order; clippy
  --all-targets clean"). Working tree was clean at HEAD, so the in-tree build is
  exactly HEAD.
- Build: `cargo build --release -p ds-daemon -p ds` — OK (16.7 s).
- Pre-deploy tests: `cargo test -p ds-daemon -p ds-device placement` green, incl.
  the DS-157 regression tests `placement::tests::deterministic_same_input_same_output`,
  `deterministic_duplicate_slot_tie_break_by_serial`, `duplicate_slot_is_rejected`
  (ds-device), and the vdev integration suite `crates/ds-daemon/tests/placement.rs`
  (boot / move / replug / vertical orientation — 4/4 ok).
- Binaries installed into `/home/catwars/Applications/deckstack-0.1.0/bin/` via
  `cp` to `.new` + `mv` (running binary was text-file-busy):
  - `ds-daemon` — sha256 `8d5a57821af28b936ebabdb55d455411c258d5ea61c5b44f85558e9ff46339b4d5`,
    identical to `target/release/ds-daemon` (sha256sum count=2);
  - `ds` — 10274824 bytes.
- Backup kept: `ds-daemon.pre-ds157-20261129` (the DS-149 build, 17858296 bytes);
  all older backups (`pre-ds149-20261129`, `pre-release-20261129-0216`,
  `pre-ds112-20261128`, `pre-drainfix`, `pre-hidfix`) untouched.
- Restart: `systemctl --user restart deckstack.service` (this unit only) at
  **2026-11-29 14:32:53 CET**.

## 2. Service health

- `systemctl --user show deckstack.service`: `ActiveState=active`, `SubState=running`,
  `MainPID=2949094`, **`NRestarts=0`** — no crash loop, no rollback needed.
- `/run/user/1000/deckstack/http.port` → **33721**; token read from
  `/run/user/1000/deckstack/token` (starts `a3d87b28…`).
- `ds-preview-link` →
  `http://127.0.0.1:8080/?token=a3d87b28ecc5b43ec8bba391d08d1e74ca0d0ebf7328915696331a7d738e7769&port=33721`
- `ds status` (new CLI vs new daemon): `ok running pid=2949094 rev=1502126
  device=hid: socket=/run/user/1000/deckstack/daemon.sock client=ds/0.1.0`.

## 3. Read-only verification of DS-149/DS-157 placement API

### 3.1 `/preview/api/state` — placement on all connected devices

`GET http://127.0.0.1:33721/preview/api/state` with `Authorization: Bearer <token>` →
HTTP 200 (rev 1501657 at capture). Connected entries:

```json
"3-2_4_2_1_0"  rollers slot 4-2  placement {"base":"horizontal","col":2,"row":3,"rot":90, "grid":{"cols":6,"rows":4}}
"3-2_4_4_1_0"  knobs   slot 4-4  placement {"base":"horizontal","col":0,"row":2,"rot":180,"grid":{"cols":6,"rows":4}}
"MHDD01AA221252301435" dial slot 1-2-3 placement {"col":0,"row":0,"rot":0,"grid":{"cols":6,"rows":4},"base":"horizontal"}
"MHKD15AA431251602831" keys slot 1-3-2 placement {"col":2,"row":0,"rot":0,"grid":{"cols":6,"rows":4},"base":"horizontal"}
"MHBS01AA461251603330" m0-base     placement null, placement_reason "base"
```

(Immediately after the restart all modules briefly read `disconnected` with
`placement: null, placement_reason: "disconnected"` — the DS-149 disconnect annotation
working — then reconnected with placement.)

### 3.2 Golden-solver cross-check + determinism (indirect, live)

Fed the live connected layout (rollers@4-2, knobs@4-4, dial@1-2-3, keys@1-3-2,
horizontal) to `tools/placement_solver.py` with `connector_semantics=True` and the
crate matrix `crates/ds-device/assets/placement-matrix.json` (byte-identical to
`docs/discovery/salon-001/placement-matrix.json`, 135 entries). **3 consecutive runs
produced identical output, matching the live daemon exactly**:

| module | golden (runs 1–3 identical) | live `/devices` | match |
|---|---|---|---|
| rollers@4-2 | 2,3,rot 90 | 2,3,rot 90 | ✓ |
| knobs@4-4 | 0,2,rot 180 | 0,2,rot 180 | ✓ |
| dial@1-2-3 | 0,0,rot 0 | 0,0,rot 0 | ✓ |
| keys@1-3-2 | 2,0,rot 0 | 2,0,rot 0 | ✓ |
| m0-base | n/a | null + reason "base" | ✓ |

### 3.3 `/preview/ws` — hello advertises placement; events flow

Raw WS client, `GET /preview/ws?token=<token>` → 101. `preview.hello` note advertises
`deck/device/<serial>/{connected,disconnected,orientation,moved,placement}`.
Subscribed `/deck/device/*`, `/devices`, `/controls`, `/telemetry/*` for 240 s while
the owner rotated modules. **19 placement topic events** captured, incl. module-level
ones with full placement objects published in one rescan (ts_ms 1795959230788):

```json
{"op":"event","topic":"deck/device/MHKD15AA431251602831/placement",
 "payload":{"kind":"keys","slot":"1-3-2",
  "placement":{"base":"horizontal","col":2,"row":0,"rot":0,"grid":{"cols":6,"rows":4}}}}
{"op":"event","topic":"deck/device/3-2_4_4_1_0/placement",
 "payload":{"kind":"knobs","slot":"4-4","placement":{"col":0,"row":2,"rot":180,"grid":{"cols":6,"rows":4},"base":"horizontal"}}}
{"op":"event","topic":"deck/device/3-2_4_2_1_0/placement",
 "payload":{"kind":"rollers","slot":"4-2","placement":{"col":2,"row":3,"rot":90,"grid":{"cols":6,"rows":4},"base":"horizontal"}}}
{"op":"event","topic":"deck/device/MHDD01AA221252301435/placement",
 "payload":{"kind":"dial","slot":"1-2-3","placement":{"col":0,"row":0,"rot":0,"grid":{"cols":6,"rows":4},"base":"horizontal"}}}
```

plus per-module `connected`/`disconnected` events. **Determinism across the replug
flap (DS-157)**: for each module the placement payloads observed across the repeated
rescans collapse to exactly two distinct values — `{"placement":null,"reason":
"disconnected"}` while off the bus and the *byte-identical* placement object every
time connected (e.g. keys: 3 connected rescans → 1 distinct payload). No tie-flip
between rescans.

### 3.4 `/controls` + frame plane

- `ds get /controls` → live values (base led `{brightness:38,color:"#1c2231",mode:
  "static"}`, knobs led, keys/dial brightness, panel image file); `/controls/panel/image`
  state events streamed on the WS during the watch.
- One read-only frame op on `/preview/ws`: `{"op":"frame","target":"keys"}` →
  `{"op":"preview.frame","target":"keys","sha256":"d0f3a3d1ae709297…","encoding":
  "base64",…}` — **20366 JPEG bytes** decoded. Frame plane healthy on the new daemon.

## 4. Camera context

`ffmpeg -f v4l2 -input_format mjpeg -i /dev/video1 -frames:v 1` at 14:35 →
`verification-ds157-deploy-cam.jpg`. The deck was out of the camera frame at capture
time (the owner was physically rearranging modules — same churn as in §3.3), so the
frame is context only.

## 5. Anomalies / notes

- Right after the restart (14:32:53) every module read `disconnected` for a few
  seconds before the hotplug rescan re-connected them; disconnected entries correctly
  carry `placement: null, placement_reason: "disconnected"`. The two stale pre-DS-149
  serial entries (`MHKB03AA221252301767`, `MHRR02AA411251602062`) still have no
  placement keys (no lifecycle event since; unchanged from the DS-149 deploy notes).
- Module connection flapped repeatedly during the owner's rotation (2× connected,
  1× disconnected per module in the watch window); each flap re-solved deterministically
  (§3.3). Watch-only; nothing was reseated by the verifier.
- Preview port is dynamic per daemon start (33269 after DS-149 deploy → 33721 now);
  `ds-preview-link` reads the current `http.port`.
- Rollback path not needed (`NRestarts=0`); backup remains at
  `ds-daemon.pre-ds157-20261129`.
