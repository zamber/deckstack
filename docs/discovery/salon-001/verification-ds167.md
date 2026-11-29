# DS-167 independent verification — per-kind screen rotation offsets + portrait key relayout

Date: 2026-11-29 (≈16:45–17:05 CET). Verifier: Mistral Vibe, acting as independent
verifier (tries to prove the implementation wrong). Ticket:
`docs/tickets/2026-11-29-ds167-screen-rotation-offsets.md`. Worktree under test:
`/var/home/catwars/repos/salon-deck-ports/salon-002-ds112-port` @ `b8614ca`
(branch `salon-002-ds112-port`, read-only for this verification). Contract sources:
`docs/contracts/consumers.md` §2/§4.1, `docs/contracts/placement.md`,
`docs/contracts/streaming.md` §1 (this repo, main).

## Verdict table

| # | Check | Result |
|---|---|---|
| 1 | Independent re-derivation of `content_rotation` from consumers.md §4.1 (rot CCW-positive, already transposed for vertical; content sent by −rot = rot CW) vs worktree `_screen_degrees` = `(rot + KIND_OFFSET) % 360` used as CW degrees via `rotate_cw` (PIL `ROTATE_270` = 90° CW) | **PASS** — sign and formula match the contract; no base term composed for seated kinds (correct: published placement is already transposed) |
| 2 | `KIND_OFFSET = {"keys": 0, "dial": 0}` — camera A/B evidence in the worktree (`docs/evidence/ds-167/cam-1930-…-upright.png` shows vertical pause bars + horizontal label at offset 0; `cam-1923-…-rot90cw.png` at offset +90 shows the glyph rotated 90° CW, triangle pointing down) | **PASS** (evidence inspected; see residual risk R2 — pinned at rot 0 only) |
| 3 | Brute-force recomputation of `deck_ui.key_index_at(rot, r, c)` for rot 0/90/180/270 — **independent** pixel-geometry model (facing panel composed per rot, `local = rot_cw(facing, rot)` via PIL transposes, window centers read back), NOT their closed form | **PASS** — all 4 maps identical, each a permutation of 0..14; tile content lands as the upright tile rotated CW by rot (`verification-ds167-bruteforce.txt`) |
| 4 | Panel window geometry vs `docs/contracts/streaming.md` §1 | **PASS** — worktree `xs=(5,104,203,303,402)`, `ys=(1,101,199)`, frame fixed 480×272, tiles 72×72; contract text matches verbatim |
| 5 | Worktree test suites | **PASS** — `python3 -m unittest discover -s tests` → **235 tests, OK** (11.2 s); `python3 tests/run.py` → **8 tests, OK, "all green"** |
| 6 | Live daemon placement (read-only, `GET /preview/api/state` Bearer, rev 24414, base horizontal): keys@2-4 rot 0, dial@1-2-3 rot 0, knobs@4-4 rot 180, rollers@4-3 unplaced (overlap), base null/"base" | **PASS** — captured in `verification-ds167-api-state.json` |
| 7 | Salon consumer (port 8766 `/state.json`) vs daemon placement | **PASS** — identical per device (slot, col, row, rot, grid, base, placement_reason); salon `placement.source = "daemon"` (consumes the daemon, no local solve); `verification-ds167-salon-placement.json` |
| 8 | Camera check (/dev/video1, mirrored feed, paper markers) — dial upright vs keys; keys portrait 5×3 at rot 90/270 | **BLOCKED** — `/dev/video1` does not exist at verification time (only an unopenable OBS virtual `/dev/video0`); keys currently seated at rot 0 (slot 2-4), so the portrait case was not observable anyway. Relied on (1)/(3)/(5) + the implementer's camera A/B crops |
| 9 | Preview webapp vs salon agree on placement/rot | **PASS** — webapp (`clients/preview-web/app.js`, DS-158 daemon-only, no embedded matrix; `placement-matrix.json` deleted) renders `/devices[].placement` with SVG `rotate(-p.rot)` (app.js:691) — the same placement object salon consumes (check 7), and `rotate(-rot)` in a CW-positive API is the same physical compensation as salon's `rotate_cw(content, rot)` |

## Independent derivation (check 1/3, summary)

Normative rule (consumers.md §2/§4.1): `placement.rot` is CCW-positive in the facing
view and already transposed for a vertical base; the frame plane streams raw
module-local frames; the consumer sends content rotated by `−rot` (CCW) = **rot CW**.
The worktree sends `rotate_cw(content, (rot + KIND_OFFSET[kind]) % 360)` — identical
for `KIND_OFFSET = 0`, which is also the only structurally possible value (the screen
is rigid with the module; a constant per-kind screen offset can only come from a
rot-0 anchor difference, which the camera A/B pinned at 0 for keys and dial).

Portrait map, derived from coordinates (not from their formula): with the module
rotated CCW by `rot` in the facing view, module-local window `(r,c)` (r∈0..2, c∈0..4,
origins x=5,104,203,303,402 / y=1,101,199) lands at facing cell
`rot 90 → (row 4−c, col r)`, `rot 180 → (2−r, 4−c)`, `rot 270 → (row c, col 2−r)`,
so the key index at window `(r,c)` is `rot 90 → (4−c)*3+r`, `180 → (2−r)*5+(4−c)`,
`270 → c*3+(2−r)` — exactly `deck_ui.key_index_at`. The brute-force PIL recomputation
(composing the facing panel per rot and rotating it CW by rot into the 480×272 local
frame, then reading window centers) reproduces the worktree's map at all 4 rots and
confirms each tile's content is the upright tile turned CW by rot.

## Live captures

- `verification-ds167-api-state.json` — daemon `/preview/api/state` devices, rev 24414
  (2026-11-29, post 16:38 daemon restart, port 35657, read-only Bearer GET).
- `verification-ds167-salon-placement.json` — salon `http://127.0.0.1:8766/state.json`
  `.placement` snapshot (source=daemon), compared field-by-field with the API: no
  mismatches.
- `verification-ds167-bruteforce.txt` — independent brute-force output (exit 0, PASS).
- Camera: none (blocked, check 8). Implementer's A/B crops referenced from the worktree:
  `salon-002-ds112-port/docs/evidence/ds-167/cam-1930-utc-after-dial-crop-upright.png`
  (offset 0: upright) vs `cam-1923-utc-ab-offset90-dial-crop-rot90cw.png` (offset +90:
  rotated 90° CW).

## Residual risks

- **R1 — dial@1-2-4 matrix entry is derived arithmetic, not camera-verified** (and
  rollers@4-3 currently unplaced: "no free candidate … overlap"). A module seated in
  a derived entry could get a wrong `placement.rot`, which would mis-rotate its
  content even though the consumer formula is right. Camera verification of derived
  entries remains open (DS-138 provenance, `placement.md` §4).
- **R2 — `KIND_OFFSET` is camera-pinned only at rot 0, base horizontal, dial@1-2-3**
  (the A/B). The offline argument says a constant offset can only be 0 (screen rigid
  with module), so risk is low, but rot 90/180/270 camera passes were not re-taken by
  this verifier (camera blocked, check 8).
- **R3 — keys portrait relayout (rot 90/270) is verified offline only**; the live keys
  module was at rot 0 (slot 2-4) during this verification, so no live portrait capture
  exists yet. The owner usually keeps keys at rot 90 — re-run the camera check when
  it is seated that way and /dev/video1 is back.
- **R4 — doc inconsistency in the worktree (not code):** the `_screen_degrees`
  docstring still says "keys=0, dial=90" while `KIND_OFFSET = {"keys": 0, "dial": 0}`
  and the camera A/B pin dial=0. Worth a one-line doc fix in the salon worktree.
- **R5 — the original ticket symptom** (dial 90° off after DS-162, which sent `rot`
  alone) is consistent with the dial having been seated at rot 90 at that time
  (DS-162 evidence notes "dial rot 90"); at the current seating (dial@1-2-3 rot 0)
  offset 0 is camera-upright. If the symptom reappears with the dial at another slot,
  suspect the matrix entry (R1), not the offset table.
- **R6 — open contradiction with DS-171 (filed after this verification, commit
  `d4968e3`):** DS-171 claims owner ground truth "everything is skewed 90° clockwise"
  in every orientation/rot and prescribes a constant `DECK_SKEW_CORRECTION = -90`
  for all screens, explicitly "IGNORE THE CAMERA". That contradicts (a) the
  contract derivation above (a constant per-kind offset can only be 0; the screen is
  rigid with the module), (b) the DS-167 camera A/B crops (offset 0 → upright glyphs
  at rot 0), and (c) the DS-143/DS-137 camera-verified rot semantics. The camera
  (/dev/video1) was absent during this verification, so the paper-marker arbitration
  could not be re-run; treat the DS-167 pinning as **provisional until the camera is
  back and the markers (not the glyph orientation alone) confirm the facing view**.
  If the markers show the true facing view differs from `raw.rotate(90, expand=True)`
  by 90°, DS-171's constant would follow — but then the webapp's `rotate(-rot)`
  (check 9) would be wrong too, which DS-133/137 camera-verified rendering argues
  against.

## Verdict

**DS-167 implementation at `b8614ca` is sound:** the consumer-side rule matches the
contract (`content sent by −rot` CCW = rot CW, no base term), the portrait key map is
geometrically exact for all 4 rots (independently re-derived), the panel geometry
matches streaming.md, both test suites are green (235 + 8), and the live daemon API
and the salon consumer agree exactly on placement. The only unproven-by-me item is
the on-camera portrait/dial check, blocked by the missing camera device — covered
instead by the offline derivation, the test suites, and the implementer's A/B crops.
