# Ticket DS-175 — key bindings follow module rotation (inverse key_index_at on the event path)

Date: 2026-11-29. Type: bug fix in the salon-deck consumer (worktree
`salon-002-ds112-port`). Ownership: salon worktree `deck_ui.py` (index maps) +
`salon_deck.py` (event path) + tests.

## Symptom (owner, 2026-11-29)

After rotating/reseating the keys module, bindings do not follow the display:
with keys rotated 90°, pressing the Backlight tile did nothing apparent, mute
set all lights to 100, prev set flame 30 — every action is shifted by the
rotation.

## Root cause (verified)

`salon_deck.py` handler: `app/salon/key/<i>` → `dispatch_key(i)` with the RAW
module-local index i (`bind_keys` binds `deck/control/keys.<i>/down` →
`app/salon/key/<i>` for raw i; hardware window i = r*5+c in the 5×3 landscape
grid). But `deck_ui.py panel()` lays `tiles[key_index_at(rotate, r, c)]` into
module-local window (r,c), and `tiles()`/`groups.slot()` are in FACING order.
So the event path must apply the window→facing map with the CURRENT keys
placement rot: `facing = key_index_at(rot, i//5, i%5)`.

## Fix

- `deck_ui.facing_index_of(rot, raw)` = `key_index_at(rot, raw//5, raw%5)`;
  `deck_ui.raw_index_of(rot, facing)` its inverse (bijection pinned in tests).
- `salon_deck.py`: the `app/salon/key/<i>` handler translates i through
  `Deck.keys_facing_index(i)`, which reads the CURRENT keys placement rot live
  from the DeckPlacement layer on every event (no caching; recomputed on every
  placement/orientation event). Base vertical needs no extra term (published
  rot already transposed). Keys unplaced/disconnected → raw index fallback.
- Dial rotate/down are not positional (no change). Other raw-index consumers
  checked: deck_map lists tiles in facing order already; the `key` CLI debug
  path takes a facing index.

## Acceptance criteria

- Unit tests: inverse map bijection vs key_index_at for all 4 rots; dispatch
  mapping at rot 90 (raw key_index_at(90,r,c) fires the slot shown at facing
  (r,c)); mapping follows placement-event rot changes without restart.
- `unittest discover` + `tests/run.py` green; vdev live test if practical.
- Deploy `systemctl --user restart salon-deck.service` only; read-only verify
  via 8766/state.json; no injection into the live deck. Owner presses physical
  buttons. Evidence in worktree `docs/evidence/ds-175/`.

## Status: In progress
