# Ticket DS-176 — key event mapping must use the same rotation as panel() pushes (DS-171 regression)

Date: 2026-11-29. Type: bug fix in salon-deck (worktree branch `salon-002-ds112-port-head`).
Status: Resolved (worktree `7f4bcd3`, 251 tests OK, deployed live).

## Symptom (owner, 2026-11-30 ~11:30)
After reorienting modules, the physical key buttons fire the wrong actions: the
Backlight tile did nothing (no dispatch log at all for its window), mute set all
lights to 100, prev set flame 30. Button text and device backlight did not change.

## Root cause
DS-171 added `DECK_SKEW_CORRECTION = -90` to `_screen_degrees()`, which `panel()`
uses as the tile-layout rotation (`rotate=self._screen_degrees("keys")`), but
DS-175's `keys_facing_index()` mapped raw key events with the bare
`placement.rot`. Display and event paths disagreed by exactly 90 deg after any
reorientation, so the tile shown at a hardware window and the action dispatched
for that window were different slots.

## Fix
`keys_facing_index()` now uses `_screen_degrees("keys")` — the exact value
`panel()` pushes with — including the flap-retention fallback. Tests bind the
production methods onto the fake deck and pin display==event mapping at
rot 90 -> deg 0 and rot 270 -> deg 180, plus live remap on placement events.
