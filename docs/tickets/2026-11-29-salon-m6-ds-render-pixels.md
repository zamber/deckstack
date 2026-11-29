# Ticket DS-169 — salon-deck M6: adopt ds-render for panel/dial pixels

Date: 2026-11-29. Type: feature (salon-deck consumer). Status: **Open**.

## Context

DS-161 (`266d68b`) productionized `crates/ds-render`: a shippable renderer peer that
owns pixels (CPU canvas + wgpu layer library: ripple/gradient/vignette/scanline) and
pushes frames to the daemon stream socket on change, with a versioned content schema
(`render.json`), reconnect handling, config hot-reload, and a systemd unit example.

salon-deck (worktree `salon-002-ds112-port`) still renders its panel/dial screen
content itself (Python `deck_ui.py` / `deck_screen.py` push path) — one more
per-consumer pixel path that can diverge from the daemon's placement/rotation model.

## Task

1. In the salon-deck worktree: route keys-panel and dial screen content through
   ds-render — salon-deck sends content state (key/panel/dial: color/file/icon/text/
   label per key + panel background, per the ds-render content schema), ds-render
   owns the pixels and pushes frames on change; salon-deck stops pushing raw frames
   for those targets.
2. Keep the consumer-side `rotate(-rot)` rule (`docs/contracts/placement.md` §9):
   ds-render consumes `placement.rot` from `/devices` and rotates content; the daemon
   still streams raw unrotated frames for other consumers.
3. Deploy order: ds-render unit first (DS-161 example), then switch salon-deck;
   verify with a private vdev + the shared demo read-only; camera check optional
   (owner).
4. Evidence under the salon-deck repo + `docs/discovery/salon-001/` (prefix ds169-).

## Constraints

- salon-deck worktree only for the consumer side; deckstack main only if the
  ds-render content schema needs a gap fix.
- DS-163..166 storm rules apply: change-detected pushes, no per-event logs.
- No hardware access; vdev only.

## Links

DS-161 (`266d68b`, `crates/ds-render`), DS-149 (placement API), DS-146/DS-162
(rotation semantics), `docs/contracts/consumers.md`.
