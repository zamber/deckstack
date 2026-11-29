# Ticket DS-162 — dial/keys screen rotation composition (base orientation × module rot), camera-verified

Date: 2026-11-29. Type: bug fix in the salon-deck consumer (salon worktree
`salon-002-ds112-port`). Ownership: salon worktree `deck_ui.py` / `salon_deck.py`
/ `deck_placement.py` + the `docs/contracts/consumers.md` §4.1 clarification.

Status: **Resolved** (2026-11-29, `55a13d6` + evidence `4aef8b9` on salon-deck branch
`salon-002-ds112-port`, worktree `salon-002-ds112-port`): base orientation × module rot
composition fixed and camera-verified (`/dev/video1` frames, before/after deploy).

## Symptom (owner, camera ground truth /dev/video1)

The daemon streams each screen's RAW unrotated module-local frame; the CONSUMER
owns rotation (`docs/contracts/consumers.md` §4.1): rotate the frame by
`placement.rot` when displaying, rotate content by `-rot` when sending, so content
reads upright on the physically rotated module to a user facing the deck. **Base
orientation needs no extra term: the published `placement` is already transposed**
(DS-137: under a vertical base the published `placement.rot` already includes the
+90). Observed live: with the base horizontal and the dial reseated at `1-2-4`
(`placement.rot` 90), the dial screen content appeared rotated 90° (not upright)
whenever salon-deck's placement table had not (yet) picked the module up; and the
base-orientation term in salon-deck's `_screen_degrees` was composed by hand
(`base_cw + rot`) instead of using the transposed `placement.rot` directly, so the
two terms can mis-combine (off by 180 when `placement.rotate_cw=false`, or
doubled) exactly as the owner reported: "the module-rot term and the
base-orientation term are mis-combined".

## Task

1. salon-deck: `_screen_degrees(kind)` must be the **published/solved
   `placement.rot` of that module, used directly as the CW content rotation**
   (content sent by `-rot` CCW = `rot` CW), with NO separate base-orientation
   term — the placement is already transposed (DS-137/DS-149). Consume the
   daemon-published `placement` field on `/devices/<serial>` (DS-149) when
   present, falling back to the local solve. Dial screen (show_mode/show_badge)
   uses the DIAL module's rot; the keys panel (repaint) uses the KEYS module's rot.
2. Camera ground truth: capture /dev/video1 with the base in horizontal AND
   vertical orientation (read the orientation READ-ONLY from the daemon
   `/preview/api/state`; never flip the hardware — the owner is actively
   tilting/reseating), record the orientation + `placement` at capture time, and
   compare the dial screen's visible orientation in the photo against
   `placement.rot` + base. Also check the KEYS panel the same way (same bug class).
3. Unit tests pinning the composition for (horizontal, rot 0/90/180/270) and
   (vertical, …) — expected values from the camera evidence + the contract
   (`docs/contracts/consumers.md` §4.1: sent content rotated by `-placement.rot`).
4. Run the branch tests, deploy to the pinned worktree, restart
   `salon-deck.service` ONLY (never deckstack.service), verify live with the
   camera, save evidence to `docs/evidence/ds-162/` in the worktree.
5. Clarify `docs/contracts/consumers.md` §4.1 if the wording leaves any ambiguity
   about the base-orientation term.

## Links
DS-137 (vertical mapping), DS-143 (rot invariant), DS-146 (per-module consumer
rotation, deployed), DS-149 (daemon-published placement), DS-152 consumer
contract, `docs/contracts/placement.md`, `docs/contracts/consumers.md` §2/§4.
