# Ticket DS-152 — consumer documentation (docs/contracts/consumers.md)

Date: 2026-11-29. Type: docs. Status: **Implemented** (2026-11-29, `063506a` on main): `docs/contracts/consumers.md` documents the peer model (placement API, rotation, reconnect, LED/backlight).
Origin: `docs/reviews/2026-11-29-deckstack-vs-hubdeck-architecture.md` §3/§4 (gap 4):
the peer model is deckstack's winning property, but it is only adoptable if documented —
any app must be able to render the deck and follow modules from docs alone.

## Scope

One new normative consumer doc + one link. No code.

## Task

1. Write **`docs/contracts/consumers.md`** — "how to build a deckstack consumer", reading
   from docs alone:
   - **Placement consumption**: `/devices/<serial>` (+ `placement` fields once DS-149
     lands — write the doc against the DS-149 shape and mark the fields `DS-149`), the
     `deck/device/*` topics (`connected` / `moved` / `disconnected` / `orientation` /
     `placement`), how to subscribe on `/preview/ws` (hello advertises `/devices` and
     `/deck/device/*`; subscribe grammar in `docs/contracts/preview.md` §4, `ipc.md` §2).
   - **Rotation semantics**: CCW-positive degrees; SVG consumers use `rotate(-rot)`;
     base orientation transposes the grid (horizontal 6x4, vertical 4x6 via
     `(c,r) -> (r, 5-c)`, `rot -> (rot+90) % 360`); the platform streams each screen's
     raw frame **unrotated** — the **consumer** rotates per-module content by
     `placement.rot` (screen-rotation responsibility split: platform reports, consumer
     rotates).
   - **Reconnect advertisement/handling**: on reseat the consumer sees
     `deck/device/<serial>/disconnected` then `connected` (or `moved` for a slot change)
     within the ≤ 2 s rescan budget (DS-134); `/devices` flips `connection` in the same
     window; consumers must re-derive placement from the new events, not cache silently
     (DS-128 pooling pattern; DS-139 live-verified).
   - **LED/backlight paths**: `/controls/base/led`, `/controls/{knobs,faders}/<n>/led`
     (single-zone per module, base rim is ONE RGB zone — DS-147 verdict), `/controls/{keys,dial}/brightness`;
     LED changes are visible as topic events (DS-144); any peer may write them, last
     write wins through the daemon's LED lane.
   - **Frame plane**: consumers that need screen content read the latest frame per
     target via the `/preview/ws` `frame` op (the daemon proxies what the driving app
     sent) — never talk to another app for it.
   - A minimal worked example (subscribe → snapshot → render loop) in pseudocode.
2. Link it from **`docs/80-integrations.md`** (one short section/entry pointing at
   `docs/contracts/consumers.md` as the entry point for external apps).

## Acceptance criteria

- `docs/contracts/consumers.md` exists, follows the house contract style (normative
  schemas referenced, tables for shapes/topics), and every claim cites the normative
  source (`schemas/state.json`, `docs/contracts/placement.md`/`preview.md`/`actions.md`);
  cross-checked against DS-149's API shape (mark DS-149-dependent fields).
- `docs/80-integrations.md` links to it.
- Docs-only gates: links resolve (no dead paths), markdown renders; no code touched —
  `git diff --stat` shows only the two files.

## File ownership (avoid parallel-agent conflicts)

- `docs/contracts/consumers.md` (new), `docs/80-integrations.md` (link edit only).
- **Not owned here**: `docs/contracts/placement.md` and `docs/contracts/preview.md`
  (DS-149 owns their placement-API updates — coordinate by referencing, not editing),
  `docs/breakdowns/**`, schemas, any crate.

## Links

Review §3/§4; DS-149 (placement API), DS-133/DS-112 (`docs/contracts/placement.md`),
DS-134/DS-139 (reconnect ≤ 2 s, live-verified), DS-144 (LED events), DS-147 (single-zone
rim), DS-145 (frame op proxy note), DS-128 (salon-deck pooling), DS-126/DS-129 (preview
webapp as the reference consumer).
