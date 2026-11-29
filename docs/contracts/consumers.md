# Contract: building a deck consumer on deckstack (DS-152)

Normative guide for any **consumer** of a deckstack daemon: a UI, an ambilight helper, a
renderer, an agent — any peer process that reads deck state/events and writes commands.
Normative schemas: `schemas/ipc-message.json`, `schemas/state.json`, `schemas/preview.json`,
`schemas/stream-frame.json`. Normative neighbours: `docs/contracts/ipc.md` (transport +
framing), `docs/contracts/state.md` (state model, `/devices`, `/controls`),
`docs/contracts/actions.md` (topics + wildcard grammar), `docs/contracts/placement.md`
(grid/matrix semantics, reconnect model), `docs/contracts/preview.md` (the `/preview`
debug surface), `docs/contracts/streaming.md` (frame plane),
`docs/contracts/cli.md` (the `ds` CLI). Operator guide: `docs/runbook.md`.

**The one rule that shapes everything below: only `ds-daemon` opens the hardware.** A
consumer never touches hidraw/USB — it talks to the daemon like every other peer (the `ds`
CLI, the MCP bridge, the preview webapp, salon-deck, agents) over the Unix socket, or reads
the opt-in loopback `/preview` surface. Commands (LED colours, images, bindings) are ordinary
state writes; events come back on subscriptions.

## 1. Connecting and subscribing

### 1.1 Three ways in

| Way | How | Use for |
|---|---|---|
| `ds` CLI (stateless, one request per invocation) | `ds get /devices --json`, `ds watch /devices --ndjson`, `ds set …` — contract `docs/contracts/cli.md` | scripting, one-shot queries, watching |
| Unix socket, NDJSON | `$XDG_RUNTIME_DIR/deckstack/daemon.sock` (fallback `~/.local/state/deckstack/daemon.sock`), dir 0700/socket 0600; one JSON request per line, one response per line (`ipc.md` §2) | your consumer's persistent connection |
| `/preview` HTTP+WS (opt-in, read-only debug surface) | `ds-daemon run … --preview` (or `/policy/preview=true` at boot; default-off), port published in `<data-dir>/http.port`; `GET /preview/api/state`, `GET /preview/ws` — contract `docs/contracts/preview.md`, operator steps in `docs/runbook.md` §4–§5 and `docs/components/daemon.md` | observing state/screens without any write access; agents/debug clients |

Auth everywhere: the per-install token in `<dir>/token` (0600), sent as
`Authorization: Bearer <token>`; on the WS upgrade only, `?token=<token>` is also accepted
(browsers cannot set headers on a WebSocket handshake). `Host` must be `127.0.0.1` or
`localhost` (else 421). Scopes: `read` (get/subscribe/watch/stream-stats), `mutate` (set/
emit/bind/stream-open), `admin` (`ipc.md` §3). Bad token → 401 / `E_AUTH`.

Socket session example (`ipc.md` §6 has the full corpus):

```sh
SOCK=$XDG_RUNTIME_DIR/deckstack/daemon.sock
TOKEN=$(cat ~/.local/state/deckstack/token)
{ printf '%s\n' \
  '{"id":0,"op":"hello","protocol":1,"client":"my-consumer/1.0"}' \
  "{\"id\":1,\"op\":\"auth\",\"token\":\"$TOKEN\"}" \
  '{"id":2,"op":"get","path":"/devices"}' \
  '{"id":3,"op":"subscribe","path":"/devices"}' \
  '{"id":4,"op":"subscribe","path":"/deck/device/*"}' \
  ; sleep 5; } | socat - UNIX-CONNECT:$SOCK
```

`/preview` WS example (read-only; `preview.md` §2/§4):

```sh
PORT=$(cat /run/user/1000/deckstack/http.port); TOKEN=$(cat /run/user/1000/deckstack/token)
# browser/JS:  new WebSocket(`ws://127.0.0.1:${PORT}/preview/ws?token=${TOKEN}`)
# on open the server sends, then you subscribe:
#   {"op":"preview.hello","protocol":1,"rev":N,"server":"ds-daemon/0.1.0","read_only":true,"note":"…"}
#   {"op":"preview.snapshot","rev":N,"state":{…,"devices":{…}},"actions":{…}}
{"id":1,"op":"subscribe","path":"/devices"}
{"id":2,"op":"subscribe","path":"/deck/device/*"}
{"id":3,"op":"get","path":"/controls"}
```

### 1.2 Subscriptions: use prefixes, never a bare `*`

The wildcard grammar (`actions.md` §2): `/` and `.` both split topic segments, `*` matches
**exactly one segment**, and a pattern matches when it is a segment-wise **prefix** of the
topic. Consequences:

- `*` **alone matches every topic on the bus** — every key press, every LED change, every
  device event, at full rate. Subscribing to `*` (or to the `/` state root) floods your
  connection and overflows the bounded per-subscriber queue (cap 1000 queued events; on
  overflow the oldest events are dropped and you get `{"op":"dropped","count":n}` —
  `actions.md` §2 backpressure). **Do not subscribe to `*`.**
- Subscribe to the **prefixes you actually need**:

```json
{"op":"subscribe","path":"/devices"}
{"op":"subscribe","path":"/deck/device/*"}
{"op":"subscribe","path":"/controls"}
{"op":"subscribe","path":"/deck/control/*"}
```

  On the control socket the same subscriptions are `ds watch /devices --ndjson` and
  `ds watch deck/device/* --ndjson` (topic spelled without the leading `/` in the CLI;
  with it in the IPC `subscribe` op).
- `/deck/device/*` already covers every serial and every lifecycle event
  (`connected|disconnected|orientation|moved|placement`); `/deck/device/*/placement` narrows
  to the DS-149 placement topic (§2). State-path subscriptions (`/devices`, `/controls`)
  deliver `{"op":"event","path":"/devices/<serial>","rev":N,"value":{…},"prev":{…}}`;
  topic subscriptions deliver
  `{"op":"event","topic":"deck/device/<serial>/connected","path":"/deck/device/<serial>/connected","ts_ms":…,"payload":{…}}`
  (topic events carry no `rev`).

## 2. Placement — consume the solved placement, do not re-implement a solver (DS-149)

Normative shape (ticket DS-149; the daemon solves placement once in `ds-device` and
publishes it — consumers delete their solver copies):

- Every `/devices/<serial>` entry gains a `placement` field **(DS-149 — mark: lands with the
  DS-149 daemon build; until then derive it per `docs/contracts/placement.md` §8, see below)**:

```json
{"MHKB03AA221252301767": {"kind": "knobs", "pid": 514, "slot": "1-4-3", "position": 78,
  "orientation": "horizontal", "connection": "connected", "last_seen_rev": 554367,
  "placement": {"col": 2, "row": 0, "rot": 90,
                "grid": {"cols": 6, "rows": 4}, "base": "horizontal"}}}
```

  `placement` is `null` when the module is unplaceable or disconnected, with
  `"placement_reason"` **(DS-149)** `"disconnected" | "no matrix entry" | "no fit" | …` when known (the
  base `m0-base` itself always carries `placement: null` — it *is* the grid, not a module on
  it):

```json
{"MHRR02AA411251602062": {"kind": "rollers", "slot": "3-3", "connection": "disconnected",
  "placement": null, "placement_reason": "disconnected"}}
```

- New bus topic `deck/device/<serial>/placement` **(DS-149)**, payload
  `{"kind","slot","placement":{…}|null,"reason"?}`, emitted on `connected`, `moved` and on
  base `orientation` change (an orientation change re-solves every module):

```json
{"op":"event","topic":"deck/device/MHKB03AA221252301767/placement",
 "path":"/deck/device/MHKB03AA221252301767/placement","ts_ms":1732000000000,
 "payload":{"kind":"knobs","slot":"1-4-3",
            "placement":{"col":2,"row":0,"rot":90,"grid":{"cols":6,"rows":4},"base":"horizontal"}}}
```

- `/preview/api/state` passes `/devices` through unchanged, and the `preview.hello` `note`
  already advertises `/devices` + `/deck/device/*`, so the new topic needs no extra
  discovery (`preview.md` §4).

**Semantics of the placement object:**

- `grid` is the base slab shape: `{"cols":6,"rows":4}` when the base is `horizontal` (flat),
  `{"cols":4,"rows":6}` when `vertical`. Cell `(0,0)` is top-left as seen facing the deck.
- `col`,`row` are the module footprint's **top-left cell** in that grid; `rot` ∈
  {0,90,180,270} is the module's absolute rotation on the grid.
- **Vertical base transposes everything** (DS-137 camera-verified): `(c,r) → (r, 5−c)`
  and `rot → (rot+90) % 360`, grid 4×6 — the published `placement` is already transposed, so
  a consumer just draws into `grid.cols × grid.rows` and never special-cases orientation
  beyond the grid size.
- Footprints (w×h in cells at rot 0; 90/270 swap w/h): **keys 4×3, knobs 2×2, dial 2×2,
  rollers 1×4, faders 2×4**. Rules: ≥ 1 cell must be on the base slab (overhang allowed), no
  overlaps, **one module per connector**. The raw matrix maps a seating `"<kind>@<slot>"` to
  its **outward connector cell**; the top-left derivation per footprint+rot (cross-position
  corner rule) is specified in `docs/contracts/placement.md` §4 — with DS-149 you get the
  derived `placement` directly and don't need it.
- Until a daemon build ships DS-149, derive the same placement per consumer from
  `docs/discovery/salon-001/placement-matrix.json` exactly as `docs/contracts/placement.md`
  §4/§8 specify (reference implementation `clients/preview-web/app.js`); the published
  `placement` and that derivation agree by contract.

**Rotation semantics (normative):** `rot` is **CCW-positive degrees**. Render APIs that are
CW-positive (SVG/CSS `rotate`) apply the minus:

```svg
<g transform="translate(CX,CY) rotate(-ROT) translate(-W/2,-H/2)"> …module content… </g>
```

## 3. Reconnection — pool device events, resync, key by connector

1. **Discover the subscriptions from `preview.hello`** — its `note` field names exactly
   `/devices` and `/deck/device/*`; subscribe to both on connect (§1.2), plus
   `/deck/device/*/placement` for DS-149 placement events.
2. **Pool/batch device events.** A flapping replug emits a burst of
   `connected`/`disconnected`/`moved`/`orientation` events; applying each one separately
   races (per-event repaint, a stale serial winning its cell). Queue them and apply the
   whole burst in **one debounced pass (~75 ms of quiet)** — at most one `/devices` resync,
   one placement pass, one repaint per burst. Working reference: the DS-128 implementation in
   `repos/salon-deck-ports/salon-002-ds112-port` — `deck_placement.DeviceEventPool`
   (debounce 0.075 s, thread-safe, injectable clock) applied in
   `salon_deck.py::_apply_device_events` (one `/devices` refresh per pass, batch events
   applied on top of the snapshot so they win over a lagging snapshot, stale serials
   dropped, one repaint).
3. **Resync `/devices` on `connected` bursts** (one `get /devices` per batch, not per event).
4. **Key your UI by `(slot, orientation)` — the connector — never by serial alone.** A
   replug with a **new serial** lands in the same connector → same `slot`/`position` → the
   new serial takes over the same cell; the old serial's `/devices` entry flips to
   `connection:"disconnected"` and is **kept** (not deleted) — disconnected serials keep
   their last `placement` until you drop them; show them as "off deck", don't keep drawing
   them on the slab. One module per connector; a duplicate slot is unplaced.
5. The daemon re-registers the module within the ≤ 2 s rescan budget (DS-134, live-verified
   DS-139: `disconnected` → `connected`/`moved` + the `/devices` flip in the same window),
   re-handshakes it and re-pushes cached frames/LEDs keyed by position within the ≤ 5 s
   reconnect budget (`placement.md` §6) — the consumer only re-renders on the events; no
   restart, no manual action. Control paths are kind-addressed (`/controls/knobs/0/…`), so
   bindings and visuals keep working on the new serial.

## 4. Screens vs LEDs — two different planes, two different models

### 4.1 Screens: raw frames on the frame plane; the consumer owns rotation

- The platform streams each screen's **raw, unrotated, module-local frame** — `keys` is the
  480×272 M4315 panel, `dial` the 240×240 M131E screen, `key:<0-14>` the 72×72 tiles
  (`streaming.md` §1 target vocabulary; `panel`/`screen` are not targets).
- Producers push DSF1 binary frames on `<dir>/stream.sock` (`ds stream push keys --file f`,
  `streaming.md` §7); the queue is latest-frame-wins per target (1 in flight + 1 waiting,
  in-flight never torn) and pushes cause **zero state churn** (S1).
- Consumers read frames over the read-only `/preview/ws` `frame` op (DS-121):

```json
{"id":900,"op":"frame","target":"keys"}
→ {"op":"preview.frame","id":900,"target":"keys","sha256":"ced50065…","encoding":"base64","data":"…"}
→ {"op":"preview.frame","id":901,"target":"dial","sha256":null,"data":null}
```

  Poll it (cheap: the daemon caches the encoded frame per target) or just use it on change;
  `sha256` tells you whether the frame changed. (DS-145: the daemon proxies the latest frame
  the driving app sent — never ask another app for screen content.)
- **Split of responsibility (normative):** the frame is module-local and unrotated. The
  consumer rotates the frame **by `placement.rot` when displaying** (SVG: `rotate(-rot)` on
  the image group, §2), and rotates content **by `-rot` when sending** it, so that content
  appears upright on the physically rotated module to a user facing the deck. Base
  orientation needs no extra handling: the published `placement` is already transposed.

### 4.2 LEDs and backlight: plain state paths (DS-144) + topic events

LEDs/backlight are **data, not a lighting engine** — any consumer writes them with an
ordinary `ds set` (mutate scope), and subscribers see the change as both a state event and a
topic event:

| State path | Example `ds set` | Topic event (payload) |
|---|---|---|
| `/controls/base/led` | `ds set /controls/base/led '{"mode":"static","color":"#1d2029","brightness":42}'` | `deck/control/base/led` → `{"control":"base","led":{…}}` |
| `/controls/knobs/<0-2>/led` | `ds set /controls/knobs/0/led '{"mode":"static","color":"#ff8800","brightness":100}'` | `deck/control/knobs.0/led` → `{"control":"knobs","index":0,"led":{…}}` |
| `/controls/faders/<0-4>/led` | `ds set /controls/faders/2/led '{"mode":"water","color":"#00ff00","brightness":80}'` | `deck/control/faders.2/led` → `{"control":"faders","index":2,"led":{…}}` |
| `/controls/rollers/<0-1>/led` | `ds set /controls/rollers/1/led '{…}'` (state path valid; the roller write itself is a one-shot-warned no-op — the M032LE has no LED command, `streaming.md` §5) | `deck/control/rollers.1/led` → `{"control":"rollers","index":1,"led":{…}}` |
| `/controls/keys/<0-14>/brightness` | `ds set /controls/keys/3/brightness 80` | `deck/control/keys.3/backlight` → `{"control":"keys","key":3,"brightness":80}` |
| `/controls/dial/brightness` | `ds set /controls/dial/brightness 42` | `deck/control/dial/backlight` → `{"control":"dial","brightness":42}` |

`led` exists only on base/knobs/faders/rollers and `backlight` only on keys/dial — e.g.
`deck/control/dial/led` and `deck/control/base/backlight` are invalid topics (`actions.md`
§1 DS-144 table). Subscribe to `/controls` for the state events and/or `/deck/control/*`
for the topic events; both stream over `/preview/ws` too (`preview.md` §4).

- **The base rim is ONE zone (DS-147 verdict):** `/controls/base/led` is a single
  `{mode,color,brightness}` object — there is no `/controls/base/led/zones` or any
  per-segment rim path, and none will be added (the base MCU addresses its rim only as
  target 0/index 0; `state.md` §1). Render the rim as one uniform glow; the firmware's own
  modes (`water`, `rainbow`, …) animate along the strip by themselves.
- LED writes are paced by a per-module token bucket at `/policy/led_rate_per_s` (default
  30/s; faders 25/s on hardware evidence) and never queue behind image pushes
  (`streaming.md` §5) — a consumer can hammer `set` safely; the newest colour wins.

## 5. Minimal end-to-end consumer (Python, stdlib only)

Renders the deck map as ASCII from the published `placement`, pools `deck/device/*` events
(75 ms debounce), resyncs `/devices` once per burst, and follows reseats — keyed by
connector, never by serial. Screen frames are fetched with the `/preview/ws` `frame` op and
rotated per `placement.rot` (§4.1).

```python
#!/usr/bin/env python3
"""Minimal deckstack deck-map consumer (DS-152 example, stdlib only).

Connects to the daemon's Unix socket, subscribes to /devices + /deck/device/*,
pools device events (75 ms debounce), resyncs /devices once per burst and prints
the deck map from /devices[<serial>].placement (DS-149). Keyed by (slot,
orientation); a new serial in the same connector takes over the cell.
"""
import json, os, select, socket, time

SOCK = os.environ.get("DECKSTACK_SOCK", "/run/user/1000/deckstack/daemon.sock")
TOKEN = open(os.environ.get("DECKSTACK_TOKEN_FILE", "/run/user/1000/deckstack/token")).read().strip()
DEBOUNCE = 0.075
FOOTPRINT = {"keys": (4, 3), "knobs": (2, 2), "dial": (2, 2), "rollers": (1, 4), "faders": (2, 4)}
LETTER = {"keys": "K", "knobs": "N", "dial": "D", "rollers": "R", "faders": "F", "m0-base": "B"}


class LineSock:
    """One NDJSON line per send/recv over the Unix socket (select-based, so a
    timeout never loses buffered bytes)."""

    def __init__(self, path):
        self.s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.s.connect(path)
        self.buf = b""

    def rpc(self, obj, timeout=None):
        self.s.sendall(json.dumps(obj).encode() + b"\n")
        return self.recv_line(timeout)

    def recv_line(self, timeout=None):
        while b"\n" not in self.buf:
            r, _, _ = select.select([self.s], [], [], timeout)
            if not r:
                return None                       # quiet: debounce window expired
            chunk = self.s.recv(65536)
            if not chunk:
                raise EOFError("daemon closed the connection")
            self.buf += chunk
        line, self.buf = self.buf.split(b"\n", 1)
        return json.loads(line)


def connect():
    for path in (SOCK, os.path.expanduser("~/.local/state/deckstack/daemon.sock")):
        if os.path.exists(path):
            ls = LineSock(path)
            break
    else:
        raise SystemExit(f"no daemon socket at {SOCK} — `ds daemon start` first (runbook §5)")
    ls.rpc({"id": 0, "op": "hello", "protocol": 1, "client": "map-consumer/1.0"})
    ls.rpc({"id": 1, "op": "auth", "token": TOKEN})
    return ls


def get_devices():
    ls = connect()
    try:
        return ls.rpc({"id": 2, "op": "get", "path": "/devices"})["result"]["value"]
    finally:
        ls.s.close()


def render(devices):
    base = next((d for d in devices.values() if d.get("kind") == "m0-base"), {})
    vertical = base.get("orientation") == "vertical"
    cols, rows = (4, 6) if vertical else (6, 4)      # base itself carries placement: null
    for d in devices.values():                        # any placed module publishes the grid
        g = (d.get("placement") or {}).get("grid")
        if g:
            cols, rows = g["cols"], g["rows"]
            break
    slab = [[" "] * cols for _ in range(rows)]
    off = []
    for serial, d in sorted(devices.items()):
        p = d.get("placement")
        if d.get("kind") == "m0-base" or not p:
            if d.get("kind") != "m0-base":
                off.append(f"{d.get('kind')}@{d.get('slot')} ({d.get('placement_reason') or 'unplaced'})")
            continue
        w, h = FOOTPRINT[d["kind"]]
        if p["rot"] in (90, 270):
            w, h = h, w
        for r in range(p["row"], p["row"] + h):
            for c in range(p["col"], p["col"] + w):
                if 0 <= r < rows and 0 <= c < cols:
                    slab[r][c] = LETTER.get(d["kind"], "?")
        # screen content for this module would be rotated by p["rot"] when drawn:
        # SVG: transform="translate(cx,cy) rotate(-p.rot) …"  (§2/§4.1)
    print(f"base {base.get('orientation', '?')}  grid {cols}x{rows}  rot CCW+, SVG rotate(-rot)")
    for row in slab:
        print("|" + "".join(row) + "|")
    if off:
        print("off deck: " + ", ".join(off))


def main():
    ls = connect()
    ls.rpc({"id": 3, "op": "subscribe", "path": "/devices"})
    ls.rpc({"id": 4, "op": "subscribe", "path": "/deck/device/*"})  # never "*" — §1.2
    devices = get_devices()
    render(devices)
    pending, last_event = [], 0.0
    while True:
        # wait at most DEBOUNCE so a quiet burst still flushes (DS-128-style pool)
        ev = ls.recv_line(DEBOUNCE if pending else None)
        if ev is None:
            pass                                  # quiet: fall through to the flush
        elif ev.get("op") == "event" and ev.get("path", "").startswith("/devices/"):
            serial = ev["path"].split("/")[2]
            devices[serial] = ev.get("value") or devices.get(serial, {})
        elif ev.get("op") == "event" and ev.get("topic", "").startswith("deck/device/"):
            pending.append(ev)
            last_event = time.monotonic()
        if pending and time.monotonic() - last_event >= DEBOUNCE:
            batch, pending = pending, []
            if any(e["topic"].endswith("/connected") for e in batch):
                devices = get_devices()           # ONE resync per burst, not per event
            render(devices)


if __name__ == "__main__":
    main()
```

CLI equivalent of the whole loop: `ds get /devices --json` for the map,
`ds watch /devices --ndjson` + `ds watch deck/device/* --ndjson` for the events.

## 6. Consumer checklist

- Connect as a peer (socket or `/preview`); never open the HID device — only `ds-daemon` does.
- Subscribe to prefixes (`/devices`, `/deck/device/*`, `/controls`, `/deck/control/*`) —
  never `*` (one-segment wildcard; bare `*` = every topic, queue overflow).
- Consume `placement` from `/devices` / `deck/device/<serial>/placement` (DS-149); don't
  re-implement the solver. Until DS-149 ships, derive it per `docs/contracts/placement.md` §8.
- Key UI state by `(slot, orientation)`, not serial; pool device events (~75 ms debounce),
  one `/devices` resync per burst; new serial in the same connector takes over the cell;
  disconnected serials keep their last placement until dropped; one module per connector.
- `rot` is CCW-positive: SVG/CSS `rotate(-rot)`; screens stream raw unrotated frames —
  rotate by `+rot` when displaying, by `-rot` when sending content.
- LEDs/backlight are state paths (`ds set /controls/…/led`, `/controls/{keys,dial}/brightness`)
  with `deck/control/<c>/{led,backlight}` topic events; the base rim is one zone (DS-147);
  per-module LED rate cap `/policy/led_rate_per_s`.
- Frames never bump `rev` and never appear in state (S1) — don't poll state for them; use
  the frame op / stream plane.
