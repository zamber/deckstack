# Ticket DS-171 — constant 90° CCW content-rotation correction (owner ground truth)

Date: 2026-11-29. Type: bug fix in the salon-deck consumer (worktree
`salon-002-ds112-port`). Ownership: salon worktree `salon_deck.py`
(`_screen_degrees`, the dial/panel push rotation) + tests in
`tests/test_placement.py`; contract `docs/contracts/consumers.md` §4.1 unchanged
(daemon keeps streaming raw module-local frames; the consumer owns rotation).

## Symptom (owner ground truth, 2026-11-29 — IGNORE THE CAMERA, it muddied the equation)

> "everything is skewed 90 degrees clockwise in relation to the deck orientation"

In EVERY base orientation (horizontal AND vertical) and every module rot, the
screens salon-deck pushes are rotated 90° clockwise too much. Current live setup:
base horizontal, keys seated vertical (placement.rot 90) and the panel does not
come out upright-portrait.

## Fix

`_screen_degrees` returns CW degrees applied to content when pushing. Output is
currently 90° CW too much, so:

    new CW degrees = (placement.rot + KIND_OFFSET[kind] + DECK_SKEW_CORRECTION) % 360
    DECK_SKEW_CORRECTION = -90        # CCW

applied for both screen kinds (keys panel, dial) in all base orientations. The
published `placement.rot` is already transposed for a vertical base (DS-137/DS-149)
— keep using it, just apply the constant. The DS-167 portrait key relayout
(`deck_ui.key_index_at`) is unchanged: it maps which key goes to which hardware
window, independent of this whole-image skew.

## Acceptance criteria

- Unit tests encoding the ground truth: content CW degrees = `(rot - 90) % 360` for
  (horizontal|vertical) × rot 0/90/180/270 × keys/dial; `key_index_at` unchanged;
  flap retention keeps the last rot.
- `unittest discover` + `tests/run.py` green in the worktree.
- Live deploy (`systemctl --user restart salon-deck.service` only) + API read-only
  verification (8766/state.json); owner eyeballs the physical deck.

## Status: In progress
