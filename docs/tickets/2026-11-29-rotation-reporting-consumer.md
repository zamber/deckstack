# Ticket DS-146 — rotation reporting vs reality + consumer-side per-module screen rotation

**Status: implemented** (2026-11-28, 6dfde16): rollers@4-2 camera-pinned on-base; per-module consumer rotation landed on salon-deck as DS-146 (199982a) and hardened by DS-162/DS-167.

Date: 2026-11-29. Type: investigation + fix across deckstack and salon-deck.

## Symptoms (owner, camera ground truth available)

1. Rollers in the preview hang off the base at an impossible position (rollers@4-2 was
   placed at cells (3,3)-(6,3) — col 6 is off the 6-wide grid; it was right before
   DS-143). Camera-check whether that seating is physical; fix matrix/generator so
   overhang keeps >=1 cell on base AND matches the camera; if the physical roller is
   fully on the bottom row, fix the connector cell.
2. The stack reports a wrong rotation for a rotated module (knob): preview renders fine
   after DS-143 but the DEVICE/salon-deck still shows it skewed — salon-deck adjusts
   only the keys panel on orientation, not the dial screen or per-module rotation.
   Requirement: the platform reports the correct per-module rotation (slot -> rot via
   the matrix invariant, DS-143) and CONSUMERS rotate their visuals per module rot
   (dial screen content rotates with the dial module's rot; keys panel with the keys
   module's rot; base orientation transposes the grid). "Should be on both": platform
   reports, consumer reacts.
3. The knob module has no screen; its "stream" is the LED ring — the preview should
   render the knob LED ring oriented per the module's rot (segment positions rotate),
   in any orientation.

## Task

- deckstack: audit the CURRENT live slots' rot against camera frames (knobs@4-4,
  dial@1-2-3, keys@1-3-2, rollers@4-2, base horizontal): capture /dev/video1, compare
  each module's physical orientation vs webapp render; fix matrix entries that
  disagree; ensure the vertical mapping (DS-137) composes with module rot correctly.
- salon-deck (branch salon-002-ds112-port, deployed worktree): rotate the dial screen
  content by the DIAL module's placement rot (+ base orientation degrees), and the
  panel by the KEYS module's rot, not just base orientation. Keys = one driven screen
  (panel), dial = its own screen; knobs/rollers/faders have no screens. Use
  docs/contracts/placement.md semantics. Tests with fakes; deploy to the pinned
  worktree + restart salon-deck.service; verify live with camera.
- Evidence under docs/discovery/salon-001/ (prefix ds146-) + salon-deck docs/evidence.

## Links
DS-137, DS-143, DS-140, DS-128, SALON-002, SALON-003, docs/contracts/placement.md.
