# Contract: deck placement, orientation and reconnect — the consumer model (DS-133)

Normative schemas: `schemas/state.json` (`$defs.device`), `schemas/preview.json` (`/preview/ws`).
State addressing: `docs/contracts/state.md` §1. Event topics + wildcard grammar:
`docs/contracts/actions.md` §1/§2. Transport + subscribe grammar: `docs/contracts/ipc.md` §2
and `docs/contracts/preview.md` §4. Design: ADR-021 (DS-112). Evidence:
`docs/discovery/salon-001/` (`placement-matrix.json`, `placement-solver.md`, `README.md`,
`verification-ds124.md`, `verification-live-ds125.md`). Reference implementation:
`clients/preview-web/app.js` (the deck map there is exactly §8's algorithm).

This contract is what a consumer needs to render the deck map and to follow modules
across reseats/rotations **from docs alone**. Everything here is read-only observation:
`/devices` state, the `deck/device/*` topics, and the `/preview` surface that carries them.

## 1. `/devices` — the placement state

`/devices` is an object **keyed by USB serial** (read at connect). One entry per module
(including the base, kind `m0-base`). Normative shape (`schemas/state.json` `$defs.device`):

| field | type | meaning |
|---|---|---|
| `kind` | enum | `keys` \| `dial` \| `m0-base` \| `faders` \| `knobs` \| `rollers` |
| `model` | string? | model name |
| `pid` | int? | USB product id (e.g. `0x0202` knobs = 514) |
| `slot` | string? | USB port path relative to the base's top hub (abs `3-2-1-4-3` → `1-4-3`; base MCU `1-4-4`) |
| `position` | int? | connector index decoded arithmetically from `slot`: `4^n + Σ (d_i−1)·4^(n−i)` over the 1-based port digits — `1-4-3` → 78, `4-4` → 31, `1-4-4` → 79 |
| `orientation` | enum? | `horizontal` (flat) \| `vertical` (upright) — deck-wide, mirrors the `deck/device/<serial>/orientation` payload |
| `connection` | enum | `connected` \| `disconnected` |
| `last_seen_rev` | int? | daemon rev of the last registry commit for this entry |
| `placement` | object? \| null | **DS-149:** daemon-solved grid placement — `{"col","row","rot","grid":{"cols","rows"},"base"}`; `null` when unplaceable or disconnected (§9) |
| `placement_reason` | string? | DS-149: why `placement` is null, when known (`"base"`, `"disconnected"`, or a solver reason, §9) |

```json
{"MHKB03AA221252301767": {"kind": "knobs", "pid": 514, "slot": "1-4-3",
  "position": 78, "orientation": "horizontal", "connection": "connected",
  "last_seen_rev": 554367,
  "placement": {"col": 4, "row": 0, "rot": 90, "grid": {"cols": 6, "rows": 4}, "base": "horizontal"}}}
```

Read it with `ds get /devices --json`, stream it with `ds watch /devices --ndjson`, or over
`/preview/ws` with `{"op":"subscribe","path":"/devices"}` — each committed change arrives
as a state event `{"op":"event","path":"/devices/<serial>","rev":N,"value":{…},"prev":{…}}`
(one per changed entry per rev; the registry batches a burst into ONE rev). The
`preview.snapshot` frame carries the same document under `state.devices`.

## 2. Identity: `(slot, orientation)`, not the serial

- The **logical identity key of a seated module is `(slot, orientation)`** in addition to
  the serial (ADR-021). Each physical connector exposes a **different slot per module
  rotation** (SALON-001), so a rotated or reseated module remaps to the same logical
  position instead of appearing as a new device. `position` is the connector index derived
  from `slot` (§1), so `position` + `orientation` is the human-readable placement.
- Control paths hang off the **kind**, never the serial or position
  (`/controls/keys/<0-14>`, `/controls/dial`, `/controls/knobs/<0-2>`, …), so bindings and
  control state follow the logical position automatically when a module moves.
- Base orientation is a one-direction tilt switch (input tag `0x2B`: `01` = flat/
  `horizontal`, `00` = upright/`vertical`, heartbeat ~2/s) and is **deck-wide**: an
  orientation event re-keys every module's `(slot, orientation)` identity.

## 3. The grid and the footprints

- Flat (`horizontal`) base: **6 cols × 4 rows**, cell `(0,0)` top-left as seen by the user
  facing the deck. **Vertical base transposes the logical grid to 4 × 6** (cols=4, rows=6)
  with **no USB hot-plug event** — only `deck/device/<base-serial>/orientation` (SALON-001
  finding 1).
- Module footprints at rot 0, in cells (w×h, flat grid, owner-measured): **keys 4×3,
  knobs 2×2, dial 2×2, rollers 1×4, faders 2×4**. `rot` ∈ {0, 90, 180, 270}; 90/270 swap
  w/h. `rot` is the module's absolute rotation on the flat grid, **CCW-positive**
  (`docs/discovery/salon-001/README.md`); in CW-positive render APIs (SVG/CSS `rotate`)
  apply `-rot` (§5).
- Modules may overhang the base edge but keep **≥ 1 cell on the base** (upstream
  clampToGrid rule, confirmed by the sweeps).
- The base itself (`m0-base`, slot `1-4-4`) is not placed on the grid; its `orientation`
  picks the grid shape.

## 4. The placement matrix — `docs/discovery/salon-001/placement-matrix.json`

The DS-122 matrix maps every observed seating to its grid placement (flat-grid
coordinates):

```json
"knobs@1-4-3": {"col": 5, "row": 0, "rot": 90, "confidence": "derived"}
"rollers@1-1-4": {"col": 0, "row": 3, "rotations": [90, 270], "confidence": "verified-camera"}
```

- Key is `"<kind>@<slot>"`; value is `{col, row, rot | rotations: […], confidence}`.
  Exactly one entry per `(kind, slot)`. `rotations` lists every rotation the same seating
  was observed at; square 2×2 modules (knobs, dial) may additionally rotate in place, so
  treat **all four rotations** of their 2×2 area as candidates.
- **`(col, row)` is the connector cell, not the footprint's top-left.** The connector cell
  is the module's **outward corner** (the corner on the deck edge); the module extends
  inward onto the grid. **Cross-position corner-indicator rule:** the module's corner
  indicator sits **diagonally across from its connector**, so at rot 0 the indicator is at
  TR for knobs/faders/rollers/dial and TL for keys, and the connector sits at the opposite
  corner of the rot-0 footprint, turned by `rot`. A connector on a **deck corner**
  (both coordinates off the grid center lines) is unambiguous: the outward corner is that
  deck corner and the footprint extends inward from it (e.g. connector (0,0) on the flat
  grid → footprint top-left (0,0)). Only **edge-middle connectors** (top/bottom/left/right
  middle, one coordinate on the grid center line) need the indicator rule to pick between
  the two candidate corners; see `topLeftOf` in `clients/preview-web/app.js` for the
  reference decode.
- `confidence`: `verified` (reference sweep), `verified-camera` (SALON-003 webcam),
  `derived` (session-relative alignment, best-effort), `derived-arithmetic` (DS-138:
  derived from the `Slot::position()` slot arithmetic + the `deck-map.svg` connector
  pins by `tools/gen_placement_matrix.py`, not swept). It is provenance, not a rank.
- Vertical base: the 4×6 render is the **facing view rotated 90° CCW** (camera-verified,
  DS-137: on the live vertical deck the webcam showed `dial@1-2-3` at facing-view
  (0,0) and `knobs@4-4` at (0,3), which the 4×6 render shows at (0,5) and (3,5)), so map
  every candidate `(col,row) → (row, 5−col)` (i.e. `(row, FLAT_COLS−1−col)`) onto the
  4×6 grid and shift `rot` by +90 mod 360 (content appears rotated an extra +90° CCW
  in the render). Solvers prefer `rot % 180 == 90` when vertical and `rot % 180 == 0`
  when horizontal (`docs/discovery/salon-001/placement-solver.md`,
  `docs/discovery/salon-001/ds137-README.md`).
- Unknown `(kind, slot)` → the module is **unplaced** ("no matrix entry"); overlap is never
  allowed ("connector taken / no fit"); a candidate with 0 cells on the base is invalid
  (overhang rule). One module per connector — a duplicate slot in the input is unplaced,
  but a slot counts as **taken only when another module was actually placed on it**; a
  module that itself ends up unplaced does not reserve its connector.
- Solvers: reference `tools/placement_solver.py` (DS-123, stdlib python) and the in-page
  JS in `clients/preview-web/app.js` (`MATRIX` + `solvePlacement`), cross-checked in
  `docs/discovery/salon-001/verification-ds124.md` §3.

## 5. Rotating tile content when a module rotates

Content rotates **with the module** — the `rot` in the matrix (and in `/devices` via the
slot) is the rotation to apply to the module's rendered content, not just its body:

- Draw the module content in its own **unrotated local frame** (footprint w×h at rot 0,
  e.g. rollers 1×4 with the two wheels along the long axis, faders 2×4 with caps along the
  long axis, the keys panel screen), then place that group inside a group rotated by the
  module's `rot` about the module center. In SVG:
  `transform="translate(cx,cy) rotate(-rot) translate(-w0/2,-h0/2)"` (SVG `rotate` is
  CW-positive, the matrix `rot` is CCW-positive — hence the minus). See `drawModule` in
  `clients/preview-web/app.js`.
- Example: rollers at rot 90/270 render as a horizontal 4×1 strip (wheels side by side
  along the long edge); fader caps travel along the module's long axis; the keys panel
  image (`frame` target `keys` / `dial`) is module-local and rotates with the module.

## 6. Following a reconnecting module

The logical position **follows the slot**, not the serial:

1. Key your UI by `(slot, orientation)` (or `position` + `orientation`), never by serial
   alone. `/devices` is keyed by serial, so a replug with a **new serial** appears as a new
   entry — carrying the same `slot`/`position` when it lands in the same
   connector+rotation — while the old entry flips to `connection: "disconnected"` (it is
   kept, not deleted). **The new serial takes over the cell.**
2. Watch the lifecycle topics (§7): `deck/device/<old>/disconnected`, then
   `deck/device/<new>/connected` (or `moved` when the same serial changes slot/rotation).
   On `connected`/`moved`, re-read `slot`/`position`/`orientation` from the payload (or
   from the `/devices/<serial>` state event) and re-solve the placement — do not assume
   the cell moved with the serial.
3. The daemon re-handshakes the module (≥ 600 ms settle, double command) and re-pushes the
   cached frames/LEDs keyed by position within the ≤ 5 s reconnect budget (ADR-021); the
   consumer just re-renders on the events. No app restart is needed or expected.
4. Control state is kind-addressed (§2), so `/controls/…` bindings and visuals keep
   working on the new serial without any consumer action.

## 7. Device lifecycle topics on the bus (and on `/preview/ws`)

Topic grammar: `deck/device/<serial>/<event>` with event ∈ `connected | disconnected |
orientation | moved | faders | placement` (`docs/contracts/actions.md` §1). Payloads:

| topic | payload | meaning |
|---|---|---|
| `deck/device/<serial>/connected` | `{"device","kind","pid","slot","position","orientation"}` | module seated; the DS-112 placement identity |
| `deck/device/<serial>/moved` | `{"kind","pid","slot","position","orientation"}` | same serial, new slot (reseat to another connector or a rotation) |
| `deck/device/<serial>/disconnected` | `{}` | module gone; its `/devices` entry flips to `connection:"disconnected"` |
| `deck/device/<serial>/orientation` | `{"orientation":"horizontal"\|"vertical"}` | base tilt — deck-wide: re-keys every module, transposes the grid (§3), no USB event |
| `deck/device/<serial>/placement` | `{"kind","slot","placement":{…}\|null,"reason"?}` | **DS-149:** this module's solved placement, republished on connected/moved/orientation change (and when its placement changes because another module moved); §9 |

On the control socket: `ds watch deck/device/* --ndjson` (topic subscription, no leading
`/`, `docs/contracts/cli.md`). On `/preview/ws`:

```json
{"id": 1, "op": "subscribe", "path": "/deck/device/*"}
{"id": 2, "op": "subscribe", "path": "/devices"}
```

Events arrive in the historical shapes (`docs/contracts/preview.md` §4): topic events
`{"op":"event","topic":"deck/device/<serial>/<event>","path":"/deck/device/<serial>/<event>","ts_ms":…,"payload":{…}}`
(`rev` absent — topic events carry no rev), state events on `/devices/<serial>` as in §1.
Wildcard grammar (`actions.md` §2): `/` and `.` both split segments, `*` matches exactly one
segment, patterns are segment-wise prefixes — so `/deck/device/*` matches every device
event of every serial, while `/deck/device/*/orientation` matches only orientation events.

Example frames:

```json
{"op":"event","topic":"deck/device/MHKB03AA221252301767/connected","path":"/deck/device/MHKB03AA221252301767/connected","ts_ms":1732000000000,"payload":{"device":"hid:","kind":"knobs","pid":514,"slot":"1-4-3","position":78,"orientation":"horizontal"}}
{"op":"event","topic":"deck/device/MHKB03AA221252301767/moved","path":"/deck/device/MHKB03AA221252301767/moved","ts_ms":1732000001000,"payload":{"kind":"knobs","pid":514,"slot":"1-2-3","position":70,"orientation":"horizontal"}}
{"op":"event","topic":"deck/device/MHBS01AA461251603330/orientation","path":"/deck/device/MHBS01AA461251603330/orientation","ts_ms":1732000002000,"payload":{"orientation":"vertical"}}
{"op":"event","topic":"deck/device/MHKB03AA221252301767/disconnected","path":"/deck/device/MHKB03AA221252301767/disconnected","ts_ms":1732000003000,"payload":{}}
{"op":"event","topic":"deck/device/MHKB03AA221252301767/placement","path":"/deck/device/MHKB03AA221252301767/placement","ts_ms":1732000003100,"payload":{"kind":"knobs","slot":"1-2-3","placement":{"col":0,"row":0,"rot":0,"grid":{"cols":6,"rows":4},"base":"horizontal"}}}
{"op":"event","path":"/devices/MHKB03AA221252301767","rev":554368,"value":{"kind":"knobs","pid":514,"slot":"1-2-3","position":70,"orientation":"horizontal","connection":"connected","last_seen_rev":554368}}
```

**Advertisement:** the `preview.hello` frame's `note` field lists exactly these
subscriptions — the `/devices` state path and the `/deck/device/*` topic pattern with
`deck/device/<serial>/{connected,disconnected,orientation,moved,placement}` — so a client can
discover them from the hello alone (`crates/ds-daemon/src/preview.rs`).

## 8. Worked example — a minimal consumer that renders the deck map

Pseudo-code (the reference implementation is `clients/preview-web/app.js`:
`openWs`/`solvePlacement`/`topLeftOf`/`drawModule`/`onDevicesEvent`):

```js
// 1. Connect to the read-only surface: ws://127.0.0.1:<http.port>/preview/ws?token=<token>
//    (Bearer header where headers are possible; loopback Host; preview.md §2).
ws.onmessage = (m) => {
  const msg = JSON.parse(m.data);
  if (msg.op === "preview.hello")    { /* note advertises /devices + /deck/device/* */ }
  if (msg.op === "preview.snapshot") { devices = msg.state.devices; render(); }
  if (msg.op === "event") {
    if (msg.path.startsWith("/devices/")) { devices = setPath(devices, msg.path, msg.value); render(); }
    if (msg.topic && msg.topic.startsWith("deck/device/")) { /* reconnect/orientation: re-solve */ render(); }
  }
};
ws.onopen = () => {
  ws.send('{"op":"subscribe","path":"/devices"}');       // placement state
  ws.send('{"op":"subscribe","path":"/deck/device/*"}'); // connected|moved|disconnected|orientation
};

// 2. Render the deck map from /devices (keyed by (slot, orientation), §2/§6):
function render() {
  const base = Object.values(devices).find(d => d.kind === "m0-base");
  const vertical = base && base.orientation === "vertical";
  const cols = vertical ? 4 : 6, rows = vertical ? 6 : 4;      // §3: 6x4 flat, 4x6 vertical
  const grid = Array.from({length: rows}, () => Array(cols).fill(null));
  const mods = Object.entries(devices).filter(([, d]) => d.kind !== "m0-base" && d.connection === "connected");
  mods.sort((a, b) => footprint(b[1].kind) - footprint(a[1].kind)); // largest first
  for (const [serial, d] of mods) {
    const entry = MATRIX[d.kind + "@" + d.slot];               // §4: placement-matrix.json
    if (!entry) { offDeck.push(serial + ": no matrix entry"); continue; }
    const rots = square(d.kind) ? [0, 90, 180, 270] : (entry.rotations || [entry.rot || 0]);
    // candidates: if vertical, map the connector cell (col,row)->(row,5-col) and
    // shift rot +90 (the 4x6 render is the facing view rotated 90 deg CCW, DS-137);
    // derive top-left via the cross-position rule (connector cell = outward corner),
    // drop 0-cells-on-base and overlaps; rank by orientation bias,
    // connector-nearest-center, (col,row,rot)
    // — connector-nearest-center is measured on the *candidate footprint*: its
    // on-base corner nearest the deck center plays the connector role in the ranking.
    const p = bestCandidate(entry, rots, d, vertical, cols, rows, grid);
    if (!p) { offDeck.push(serial + ": no fit"); continue; }
    mark(grid, p);                                              // occupy cells
    drawModule(serial, d, p, vertical);                        // §5: body at (col,row), content rotated by -rot
  }
}
```

Reconnect handling is just this loop re-run on the next `deck/device/*` event: the module
whose `slot` changed (`moved`) or the new serial (`connected` after `disconnected`) is
re-solved from its own `slot`, so the cell follows the connector and the new serial takes
the cell (§6). The full working version — including the solver tie-breaks and the SVG
rotation of tile content — is `clients/preview-web/app.js` (`// ---- deck map` block),
served as a static app against any `--preview` daemon (see `clients/preview-web/README.md`).

## 9. DS-149 — placement solved by the daemon (`/devices` fields + the `placement` topic)

Since DS-149 the **daemon owns placement**: the solver and the matrix live in the
`ds-device` crate (`crates/ds-device/src/placement.rs`, matrix embedded from
`crates/ds-device/assets/placement-matrix.json` — a generated copy of
`docs/discovery/salon-001/placement-matrix.json` kept in sync by
`tools/gen_placement_matrix.py --sync-crate`/`--check`). It is the Rust port of
`tools/placement_solver.py` with the same connector-cell semantics and tie-breaks as §4,
so `/devices` and the `placement` topic are authoritative — a consumer can render the
deck map straight from `placement` and does not need to re-solve (the in-page JS solver
remains as the cross-checked reference implementation).

**`/devices/<serial>` fields (DS-149)** — added to §1 (`schemas/state.json` `$defs.device`):

```json
"placement": {"col": 0, "row": 0, "rot": 90,
              "grid": {"cols": 6, "rows": 4}, "base": "horizontal"}
```

- `col`/`row`: top-left cell of the module footprint on the orientation's grid — may be
  negative when the module overhangs the edge (≥ 1 cell stays on the base, §3).
- `rot`: **CCW-positive degrees on that grid** ∈ {0, 90, 180, 270}; SVG/CSS consumers apply
  `rotate(-rot)` (§5).
- `grid`: `{"cols":6,"rows":4}` when `base:"horizontal"`; `{"cols":4,"rows":6}` when
  `base:"vertical"`.
- `base`: `"horizontal"` \| `"vertical"` — the deck-wide tilt switch (§2/§3).
- `placement` is **null when the module is unplaceable or disconnected**; then
  `placement_reason` carries the known reason: `"base"` (the base MCU is not placed on
  its own grid), `"disconnected"`, or a solver reason (e.g. `"no matrix entry for
  keys@9-9"`, `"connector 1-1-3 already taken by faders@1-1-3"`, `"no free candidate:
  all N candidate(s) for …@… overlap placed modules"`, `"no candidate keeps >= 1 cell on
  the CxR base"`).

**Vertical base (§3/§4):** horizontal → grid 6×4; vertical → the transpose
`(c,r) → (r, 5−c)` (i.e. `(row, FLAT_COLS−1−col)`), `rot → (rot+90) % 360`, grid 4×6
(DS-137 camera-verified). The daemon applies this inside the solver, so both `placement`
and the `grid`/`base` fields always describe the orientation's own grid.

**Topic `deck/device/<serial>/placement`** — emitted on `connected`, `moved`, a base
orientation change, and whenever another module's move changes this module's solved
placement. **DS-163: emission is change-detected per serial** — the event goes out only
when the payload (`kind`/`slot`/`placement`/`reason`) differs from the last one emitted
for that serial, so an idle deck produces **zero** `placement` events and duplicate
lifecycle events do not bump `rev` (the `/devices` entry is only re-committed when it
actually changed). Payload:

```json
{"kind": "knobs", "slot": "1-2-3",
 "placement": {"col": 0, "row": 0, "rot": 90, "grid": {"cols": 6, "rows": 4}, "base": "horizontal"}}
{"kind": "dial", "slot": "9-9", "placement": null, "reason": "no matrix entry for dial@9-9"}
```

`reason` is present exactly when `placement` is null and the reason is known. Subscribe
with `deck/device/*` (or `/deck/device/*` on `/preview/ws`, §7); the `/devices` state
event for the same serial carries the same `placement` in `value`.

**Screen frames vs. placement — the split of responsibility:** the platform streams each
screen's **raw frame unrotated** (module-local pixels, `/preview` `frame` op /
`ds frame <target>` — the `keys`/`dial` panel images are module-local, §5). The
**consumer rotates the frame per `placement.rot`** (SVG `rotate(-rot)` about the module
center, §5) and places the module body at `placement.col/row` on the `placement.grid`.
The daemon never rotates frame pixels; it only solves `placement`.
