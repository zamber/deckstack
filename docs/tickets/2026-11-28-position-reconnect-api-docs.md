# Ticket DS-133 — consumer docs: position/orientation API + advertised reconnect events

Date: 2026-11-28. Type: documentation (docs/ only, plus contract text if the preview
surface does not actually advertise what it serves).
**Status: implemented** (2026-11-28, 0fa8d50): the consumer model is
`docs/contracts/placement.md`; `preview.hello` advertises `/devices` +
`/deck/device/*` (see `docs/contracts/preview.md` §4).

## Goal

Any app should be able to consume the deck placement intuitively from docs alone:

1. Document the position/orientation model for consumers: /devices entries
   (kind, slot, position, connection, orientation), the (slot, orientation) identity
   key, the flat 6x4 / vertical 4x6 grid, footprints (keys 4x3, knobs/dial 2x2,
   rollers 1x4, faders 2x4), the placement matrix semantics (connector cell = module's
   outward corner; cross-position rule for the corner indicator),
   docs/discovery/salon-001/placement-matrix.json + placement-solver.md as reference.
   HOW TO ROTATE TILES when a module rotates (content rotates with the module; rot in
   the placement) and how to map reconnecting modules (logical position follows the
   slot; a replug with a new serial takes over the cell).
2. Reconnection API advertisement: check docs/contracts/preview.md + the actual
   /preview/ws hello/snapshot payload — are the device topics
   (deck/device/<serial>/{connected,disconnected,orientation,moved}) and the
   /devices subscribe path listed/advertised? If not, add them to the contract AND to
   the hello payload (code change in crates/ds-daemon/src/preview.rs is in scope for
   this ticket if the advertisement is missing).
3. A worked example: a minimal consumer that renders the deck map (pseudo-code or the
   preview-webapp as reference implementation).

Files: docs/contracts/*.md, docs/discovery/salon-001/*.md, optionally
crates/ds-daemon/src/preview.rs + tests. Proofread pass over all touched docs (DS-136).

## Links
DS-112, DS-113, DS-121, DS-124, DS-130, SALON-002, SALON-003.
