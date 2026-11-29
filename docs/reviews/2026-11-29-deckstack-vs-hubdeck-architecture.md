# Review 2026-11-29 — deckstack vs hubdeck (Przemotar Rust fork): data architecture & abstraction layer

Comparison requested by the owner: can deckstack be a contender that exposes an easier
API than the built-in device stack, where backlight, video and button handling are
malleable and interchangeable between multiple client processes?

Sources: `repos/deckstack` (this repo, `docs/10-architecture.md`, `crates/*`), the
Python hubdeck (`repos/hubdeck`, bell0x07 lineage: one Python process, `engine.py`,
plugins as in-process/plugin_runner) and the Rust fork (`repos/hubdeck-upstream`,
zamber/hubdeck-1 = the Przemotar lineage: `ARCHITECTURE.md`, `crates/mh-protocol`,
`crates/mh-device`, `app/src-tauri/src/engine/*` incl. `gpu.rs`, `placements.rs`).

## 1. Side-by-side

| Concern | hubdeck Python (bell0x07) | hubdeck Rust fork (Przemotar) | deckstack (ours) |
|---|---|---|---|
| Process model | one Python process; engine loop owns HID, bus, scheduler, rendering, lighting | Tauri app: `mh-device` hub (1 reader thread/module, 1 s re-enum) → engine → profile/actions, plugin host, local API, UI | one `ds-daemon`; all clients are unprivileged peers over Unix socket (NDJSON control + binary frame stream) |
| HID ownership | the process itself | `mh-device` crate inside the app | `ds-device` inside the daemon only; **no other process may open the device** |
| State model | config = YAML/JSON object graph, in-memory, engine-owned | profile JSON files (atomic writes, versioned) + engine state | single durable state document, rev'd, JSON-schema'd; every change is a bus event |
| Event model | internal bus inside the process | engine routes events to actions; local API exposes HTTP+WS with token | router = the bus; topics `deck/control/*`, `deck/device/*`, state-path events; any peer can subscribe/emit |
| Abstraction of device layout | `device/layout.py` inside the app; slots table in the app UI | `placements.rs` — JSON table `"<kind>@<slot>" → {col,row,rotation}` stored in app data dir; UI is a client of it | placement matrix lives in `docs/discovery/salon-001/placement-matrix.json` + solver duplicated per consumer (`tools/placement_solver.py`, JS port in preview webapp, `deck_placement.py` in salon-deck) — **the gap** |
| Rendering | Pillow CPU canvas in the engine loop | CPU canvas (`engine/canvas.rs`) + optional wgpu shader layers (`engine/gpu.rs`, WGSL, measured 1.5 ms vs 9.1 ms CPU on RTX 3060 Ti); panel frames JPEG-chunked to module | frame plane: daemon encodes JPEG per module, latest-frame-wins queue, ~24 fps displayed; consumers render their own |
| LED/backlight | engine lighting code, effects in-process | engine `leds.rs` + living-deck GPU effects driving LEDs | LED/backlight are **state paths** (`/controls/*/led`, `/controls/{keys,dial}/brightness`) + topic events (DS-144); any consumer can set them |
| Extensibility | plugins as separate processes w/ manifest + JSON Schema (target), today mixed | plugins as separate processes over WebSocket, manifest + schema, OpenAction-ish wire | `ds-plugin-sdk` phase 5; actions are data (bindings), not hardcoded catalog (ADR-007) |
| Multi-client | effectively single-client (the one process) | local API HTTP+WS token: CLI, MCP, hooks — many clients | many peers by design: CLI, MCP bridge, preview webapp, salon-deck, agents |
| Hot-plug | manager re-inits modules | hub re-enumerates every 1 s, redraws on return | daemon rescan (DS-134 live-path re-enum ≤ 2 s), `/deck/device/*` events advertised in preview hello |

## 2. Where hubdeck wins and why

1. **Layout/placement is a first-class, stored, queryable model** (`placements.rs`):
   one table, written atomically, exposed to the UI as data. In deckstack the placement
   knowledge is *derived per consumer* — the same solver exists in Python (tools + salon-deck)
   and JS (webapp). Three copies, three chances to diverge (already happened: DS-124/129
   python-vs-JS semantic mismatches). Fix: move it into the daemon (DS-149, below).
2. **Heavy pixels/effects off the main loop, on the GPU**: `engine/gpu.rs` (wgpu WGSL
   shader layers), measured against CPU (`docs/LIVING-DECK.md`: ripple 9.1 ms CPU vs
   1.5 ms GPU). Rendering never blocks HID because HID is on dedicated blocking threads
   and the engine never holds a lock across I/O. In salon-deck the ambilight capture →
   colour extraction → LED commands all run in the Python asyncio loop = the CPU strain
   the owner observed. Fix: a Rust helper crate that consumes frames/events via the
   daemon socket and only *commands* LEDs through the daemon (DS-151).
3. **One process per concern, one wire between them**: plugin host spawns one process
   per plugin; nothing in-process is privileged. salon-deck today bundles UI + placement +
   ambilight + bindings in one bin. Fix: split into module surfaces over the deckstack API
   (DS-150).

## 3. Where deckstack already wins

- **Peer model**: hubdeck's API is token'd localhost HTTP/WS but the engine is still one
  process; deckstack makes every client a peer — salon-deck, preview webapp, agents and
  CLI all subscribe to the same rev'd events. That is exactly the "malleable,
  interchangeable consumers" property the owner wants; it just needs to be *documented*
  (consumer docs: rotation mapping, reconnect handling) so any app can adopt it.
- **Separation of control and frame planes** (ADR-004/005): NDJSON control + binary
  stream, latest-frame-wins per module, no state churn at 32 fps. hubdeck pushes frames
  through the engine's writer threads; we keep frames out of the state lock by design.
- **LED/backlight as data, not opinion**: `/controls/base/led`, `/controls/knobs.0/led`,
  `/controls/keys/0/brightness`… any consumer writes them; DS-144 added topic events so
  subscribers see changes. hubdeck keeps lighting as engine code/plugins.
- **Hardware locking solved structurally**: only `ds-daemon` opens HID (hidapi/libusb).
  Any helper (Rust ambilight, renderer, salon-deck) is a peer that *reads* state/events
  and *writes* commands through the socket. This answers the owner's locking question:
  the Rust rewrite must not touch hidraw — it talks to the daemon like everyone else.

## 4. Gaps to close (ticketed as DS-149..DS-153)

| # | Gap | Direction |
|---|---|---|
| DS-149 | Placement solved per-consumer (3 solver copies) | daemon exposes solved placement: `/devices` gains `placement {col,row,rot,grid{cols,rows},orientation}` per device + `/deck/placement` topic on reseat/orientation; matrix embedded in a `ds-placement` crate (single source), webapp/salon-deck consume, their solvers deleted |
| DS-150 | salon-deck is one bin (UI+placement+ambilight+bindings) | split into module surfaces (UI app, ambilight helper, placement client) talking over the deckstack API; keys+dial screen driving may stay interlocked in the UI app |
| DS-151 | ambilight/video→LED in Python asyncio = CPU strain | Rust crate (`ds-ambilight` or salon-side binary) with tokio: subscribes to frame stream + events, computes colours, sets `/controls/*/led` via API; no HID. Optional wgpu canvas later for GPU effects (hubdeck `gpu.rs` as reference, WGSL shader layers) |
| DS-152 | Consumer docs for rotation/reconnect | `docs/contracts/placement.md` becomes the normative consumer doc: rotation semantics (CCW-positive, `rotate(-rot)` SVG), per-module screen rotation responsibility (platform streams raw frame; consumer rotates), reconnect advertisement (preview hello lists `/devices` + `/deck/device/*`; salon-deck pooling DS-128) |
| DS-153 | Renderer as intermediary not bound to the Python loop | frame rendering for keys/dial screens moves out of salon-deck into a small Rust renderer process (or into ds-daemon's frame plane) that owns the canvas; Python UI only sends content (icons/labels) as state |

## 5. Verdict

The contender thesis holds: deckstack's peer + rev'd-event + frame-plane architecture is
*more* decoupled than hubdeck's single-engine model, and its LED/backlight-as-state is
more malleable than hubdeck's engine-owned lighting. What is missing is exactly what
hubdeck has and we don't: (a) placement as a queryable, daemon-owned abstraction instead
of per-consumer solvers, (b) heavy pixel work in Rust/wgpu off the consumer loop, (c) the
consumer documentation that makes the abstraction adoptable. DS-149..153 close those.
