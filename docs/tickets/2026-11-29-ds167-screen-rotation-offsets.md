# Ticket DS-167 — per-kind screen rotation offsets + portrait key relayout, camera-verified

Date: 2026-11-29. Type: bug fix in the salon-deck consumer (worktree
`salon-002-ds112-port`). Ownership: salon worktree `deck_ui.py` / `salon_deck.py`
(screen render + push path) + `docs/contracts/consumers.md` §4.1 (rotation
semantics per kind) + verification doc `docs/discovery/salon-001/verification-ds167.md`.

## Symptom (owner, camera ground truth /dev/video1 — NOTE: the camera feed is
MIRRORED; the owner taped a paper with vertical/horizontal bottom-plane markers
on the base for orientation reference)

1. After DS-162 (`_screen_degrees == placement.rot`), the **keys panel is upright
   and correct**, but the **dial image is rotated 90° relative to the keys**.
   The dial module's rot-0 anchor differs from the keys' by 90° (its connector /
   corner-indicator seating), so `placement.rot` alone is not the right
   content rotation for the dial. Fix: a per-kind offset table, camera-verified
   for rot 0/90/180/270 × base horizontal/vertical.
2. When the **keys module is reconnected rotated 90°** (placement.rot 90/270),
   the panel image is not rebuilt in portrait: the 15 keys must be relaid from
   the 3-row × 5-col landscape grid into the 5-row × 3-col portrait grid (i.e.
   the whole panel image is rotated by the module rot before pushing, and each
   key's content lands at its rotated coordinate). Same rotation must apply to
   the panel background/image. Owner keeps the keys connected rotated 90° for
   verification.

## Rule to implement (consumer side; daemon keeps streaming raw module-local
frames — docs/contracts/consumers.md §4.1)

`content_rotation(kind) = (placement.rot + KIND_OFFSET[kind]) % 360` where
KIND_OFFSET is camera-pinned (keys=0 works today; dial=±90 to be determined from
the camera). For the keys panel at rot 90/270 additionally relayout keys to the
portrait grid (equivalent to rotating the composed panel image). The dial has a
single screen, so only the image rotation matters.

## Acceptance criteria

- Camera capture (/dev/video1, mirrored — account for it; use the paper markers)
  with base horizontal: keys at rot 0 upright; keys at rot 90 → panel content
  upright in portrait (5×3 key grid); dial at rot 0/90/180/270 → dial image
  upright relative to the keys in every case.
- Base vertical: same checks (published placement is already transposed).
- Unit tests pinning the offset table and the portrait relayout (key index →
  portrait coordinate map) for all 4 rots.
- `unittest discover` + `tests/run.py` green in the worktree; live verification
  doc with camera captures in `docs/discovery/salon-001/verification-ds167.md`.
- No daemon changes required (contract unchanged); if a daemon-side change turns
  out to be needed, file a separate ticket and report instead.

## Status: **In progress** (2026-11-29, ticket `35c5722`; implementer running in the salon worktree `salon-002-ds112-port`; verification doc `docs/discovery/salon-001/verification-ds167.md`).
