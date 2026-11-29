# Ticket DS-150 — decouple salon-deck into module surfaces

Date: 2026-11-29. Type: refactor (salon-deck side). Status: **Superseded** — the split is
implemented with a breaking change (alpha: no backwards compat) by **DS-158** (local
solver deleted, daemon-only placement) and **DS-160** (final split deploy: worktree
unit, `placement.source=daemon` no fallback, `ds-antilight` backend).
Origin: `docs/reviews/2026-11-29-deckstack-vs-hubdeck-architecture.md`
§4 (gap 2): salon-deck is one bin bundling UI + placement + ambilight + bindings
(`salon_deck.py`, `deck_map.py`, `deck_placement.py`, `deck_backlight.py`,
`deck_screen.py`, `deck_dial.py`, `deck_stream.py`, `deck_system.py`). Depends on
**DS-149** (placement from the daemon API); until DS-149 lands, keep
`deck_placement.py` as-is and only do the design doc + non-placement split.

## Scope

Work happens in the salon-deck **worktree** `repos/salon-deck-ports/salon-002-ds112-port`
(branch `salon-002-ds112-port`), not in the main salon-deck checkout. Split the monolith
into a thin UI app + helper surfaces that consume the deckstack API; delete the local
placement solver once DS-149 is available.

## Task

1. **Design doc first**: `docs/breakdowns/salon-deck-decoupling.md` (in this repo) — target
   process/module layout, which surfaces talk to the daemon socket vs. to each other,
   what stays in the UI app, migration steps, rollback. Review before code.
2. Split `repos/salon-deck-ports/salon-002-ds112-port` into:
   - **UI app** (thin): deck map view, bindings UI, and — allowed to stay interlocked in
     the UI app — **keys + dial screen driving** (`deck_screen.py`/`deck_dial.py`
     content pipeline), since screens and map belong together visually;
   - **helpers**: ambilight/backlight (extracted; eventually replaced by DS-151's Rust
     helper — keep the extraction interface-compatible), deck map/placement client,
     stream/system helpers as separate modules or processes per the design doc.
3. Replace `deck_placement.py` with a consumer of the DS-149 API: read
   `/devices/*/placement` + subscribe `deck/device/*/placement` (and `connected` /
   `moved` / `orientation` for re-render triggers). Delete the local solver port once
   DS-149 is deployed; until then, keep it behind an env flag defaulting to the DS-149
   path when available.
4. Keep behavior identical: same screens, same LED effects, same bindings. Tests with
   fakes against the vdev (`target/debug/ds-vdevctl --socket /tmp/ds121-demo/vdev.sock`,
   port 39955); live verify read-only with the camera only if the owner approves a
   salon-deck.service restart (separate deploy step, never the deckstack daemon).

## Acceptance criteria

- Design doc committed before the split; each helper has its own entrypoint/module and a
  fake-based test (vdev state + WS events) green.
- With DS-149 deployed, the UI renders the deck map **from `/devices/*/placement`
  alone** (no local solver); on vdev `move`/`replug`/`orientation` the map follows
  within one event round-trip.
- No HID access from any salon-deck surface (all device I/O via the daemon socket);
  grep-auditable.
- salon-deck worktree tests + `python3 -m compileall` green; evidence under the
  worktree's `docs/evidence/` (prefix ds150-).

## File ownership (avoid parallel-agent conflicts)

- `repos/salon-deck-ports/salon-002-ds112-port/**` (the whole worktree).
- `docs/breakdowns/salon-deck-decoupling.md` (this repo).
- **Not owned here**: anything in `repos/deckstack` outside `docs/breakdowns/` — in
  particular no daemon/crate changes (that is DS-149/DS-151), no `clients/preview-web`,
  no `docs/contracts/` (DS-149/DS-152 own those).

## Links

Review §4 gap 2; DS-149; DS-112/DS-133 placement contract; DS-128 (salon-deck pooling),
SALON-002/SALON-003; hubdeck plugin-host model (one process per plugin) as the shape
reference: `repos/hubdeck-upstream/ARCHITECTURE.md`.
