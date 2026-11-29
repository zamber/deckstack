# Ticket DS-159 — placement-aware logical light targeting in ds-ambilight

Date: 2026-11-29. Type: feature. Status: **Implemented** (2026-11-29, `a8b68cf` on main): `amblight.json` uses placement-aware selectors (`kind`/`slot`/`order`/`palette`/`source_region`), resolved against live `/devices` placement on every placement change; reattach remaps live.
**ALPHA: no backwards compatibility** with the concrete-LED-path config format —
`amblight.json` switches to selectors wholesale (old configs are rejected with a clear
error, not migrated).

Builds on DS-151 (the ambilight crate, on disk as `crates/ds-ambilight` — see File
ownership for the exact path) and DS-149 (daemon placement).

## Spec

- Config (`amblight.json`) stops listing concrete LED paths per region. Assignments use
  **selectors** resolved against LIVE placement from the daemon: `/devices[].placement`
  `{col,row,rot,grid,base}` and `deck/device/<serial>/placement` events.
- Selector forms:
  `{"kind": "knobs"|"faders"|"rollers"|"dial"|"keys", "slot"?: "1-2-3", "order"?: "by_distance_to:<kind|slot>" | "by_grid_x" | "by_grid_y" | "by_distance_to_cell:[c,r]", "palette"?: "gradient" | {"colors":[...]}, "source_region"?: {"frame":"keys"|"dial"|"key:N", "rect":[fx,fy,fw,fh], "mode":"average"|"dominant"|"band", "columns"?:N}}`.
- Resolution: placement events (pooled ~75 ms, one `/devices` resync per burst — the
  same pattern as salon-deck's DS-128 pool) trigger re-resolve of all selectors to
  concrete control paths (`/controls/<kind>/<n>/led`, `/controls/base/led`, brightness
  paths). Reattach/reseat/orientation therefore remap lights automatically; stale
  serials drop; one module per connector.
- The hardcoded LED-path allow-list stays as the WRITE gate (only `/controls/*/led` +
  backlight paths writable), but the config no longer needs concrete paths — selectors
  are validated to resolve to allowed paths.
- Keep the existing frame sources (screen-frames via `/preview/ws` frame op, camera via
  ffmpeg) and colour math. salon-ui only writes semantic intent into this config
  (atomic temp+rename).

## Task

1. `config.rs`: selector schema + validation (unknown kind/order/palette → config error
   at load, listing the offending selector); reject legacy concrete-path regions.
2. New resolve step (e.g. `resolve.rs`): daemon placement snapshot + `deck/device/*`
   subscription with ~75 ms pooling → one `/devices` resync per burst → map selectors
   to concrete writable paths; recompute on every placement/orientation/connected/
   disconnected burst.
3. `pipeline.rs`/`writer.rs`: consume resolved paths; write gate = allow-list check on
   the resolved path before every write.
4. Tests: unit (selector resolution against fixture placements incl. reseat + vertical
   transpose), integration on own vdev (DS-149 placement present): change a module's
   slot via `ds-vdevctl move`, assert the light target remaps within one event burst.

## Acceptance criteria

- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace` green.
- vdev e2e: `amblight.json` with selectors only (no concrete paths) drives the right
  LEDs; `move`/`replug`/`orientation` remap automatically; stale serial dropped.
- Legacy config (concrete paths) fails at load with a clear error (alpha break).
- No HID; shared demo socket read-only; never restart deckstack.service.

## File ownership (avoid parallel-agent conflicts)

- `crates/ds-ambilight/**` — the whole ambilight crate tree (the task text spells the path
  "crates/ds-ambilight"; the crate DS-151 landed under is `crates/ds-ambilight`, Cargo
  package `ds-ambilight` is a typo for `ds-ambilight`). This ticket owns that directory.
- **Not owned here**: root `Cargo.toml`, all other crates, salon-deck worktree
  (DS-160), docs, webapp (DS-158). The `ds-antilight.service` unit name belongs to
  DS-160 and is kept as spelled there.

## Links

DS-151 (ambilight crate), DS-149 (placement API), DS-128 (salon-deck event pooling
pattern), DS-144 (LED paths + events), DS-147 (base rim single zone),
`docs/contracts/consumers.md`, `docs/contracts/placement.md`.
