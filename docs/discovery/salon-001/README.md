# SALON-001 evidence — connector/orientation mapping session (2026-11-27)

Hardware session on the salon deck (base `MHBS01AA461251603330`), daemon 0.1.0 on
`hid:`. Probe module: 3xKnob (`MHKD15AA431251602831`, USB 2516:0202), swept across the
accessible connectors at rotations 0/90/180 deg CCW. Raw captures: /tmp/ds112-hw/
(events*.log, usb-step*.txt, connector-map.csv).

## Findings

1. **Base orientation** is a one-direction tilt switch: flat = tag 0x2B payload `01`
   (`horizontal`), upright = `00` (`vertical`); ~2 reports/s heartbeat; the magnetic
   leg is NOT a separate sensor — attaching it only tilts the base. Vertical base
   transposes the logical grid 6x4 -> 4x6 with no USB hot-plug.
2. **Each physical connector exposes a different USB slot per module rotation** —
   (slot, rotation) is the identity key, confirming DS-112's premise:

   | connector (flat base) | rot0 | rot90 | rot180 |
   |---|---|---|---|
   | top-left    | 1-2-3 | 1-2-4 | — |
   | middle-top  | 3-1   | 1-1-1 | 3-3 |
   | top-right   | 3-4   | 1-4-3 | 1-4-1 |
   | bottom-left | 1-2-2 | 4-4   | — |
   | bottom-middle | 4-2 | 2-3  | 2-1 |
   | bottom-right | 1-1-3 | 1-3-4 | 1-3-1 |

   Slot = USB port path relative to the base's top hub (abs path minus leading
   `<bus>-<rootport>`, e.g. abs `3-2-1-4-3` = slot `1-4-3`). Base MCU = `1-4-4`.
3. **Cross-validation with the upstream reference unit**: our slots 1-3-4 (dial),
   1-4-3 (knobs), 2-3 (keys), 3-3 (rollers), 1-1-3 (faders), 1-4-4 (base) all match the
   reference slot table; 1-1-1 and 1-2-4 are the documented over-edge connectors.
   Corner connectors were not seatable in some rotations (as documented).
4. **Defect (DS-120)**: every module unplug fully restarts the daemon (pid changed
   824920 -> 1356741 -> 1415680 -> 1487691 across the session); `/devices` stays empty
   in the 0.1.0 alpha, so there is no slot/position state surface today.

## Files

- `connector-map-labeled.csv` — raw sweep rows with physical labels
- `deck-map.svg` — visual map of the base (flat orientation) with slots per rotation
- `tools/map_connectors.py` — capture/watch/render tooling

## Keys-module sweep (2026-11-27, second pass, labeled live)

Probe: 15xKey IPS (`2516:01fe`). 11 seatings logged; the "not possible" seatings
(top-middle vertical, everything at 180, parts of 270) produced no rows, as expected.

| seating | slot |
|---|---|
| top-left, vertical, logo bottom (its shipped spot) | 2-2 |
| top-right, vertical | 1-3-2 |
| bottom-right, vertical | 1-3-4 |
| bottom-middle, vertical | 1-1-2 |
| bottom-left, vertical | 2-3 |
| rot90cw (logo left), left side | 1-2-2 |
| rot90cw, left with roller space on left | 4-1 |
| rot90cw, right with roller space on right | 4-2 |
| rot90cw, full right | 2-4 |
| rot270 (logo right), right edge | 1-4-1 |
| rot270, left with roller space on left | 3-3 |

Note the keys module uses different connector points than the knob module: the same
physical connector yields a different slot per module kind (e.g. bottom-left is
1-2-2 for the knob at rot0 but 2-3 for the keys vertical). 2-3 is the reference
unit's keys slot; 1-3-4 is the reference dial slot — the screen physically covers
the dial's connector. `connector-map-keys2-labeled.csv` has the raw rows.

## Faders-module sweep (2026-11-27)

Probe: 5xFaders (`2516:0200`). 12 seatings logged (the 90cw round was entirely
not seatable). Alignment note: the first upright round described 5 seatings but one
was a duplicate, so 4 upright + 2 rot180 + 6 rot270 = 12 logged.

| seating | slot |
|---|---|
| upright, right edge | 1-2-2 |
| upright, right with roller space | 4-1 |
| upright, middle (knob spaces both sides) | 4-2 |
| upright, full right | 2-4 |
| rot180, right | 1-1-3 |
| rot180, middle | 1-4-1 |
| rot270, top-left | 3-3 |
| rot270, top-right | 1-1-1 |
| rot270, middle-right | 1-4-3 |
| rot270, bottom-right | 1-3-4 |
| rot270, bottom-middle | 1-1-2 |
| rot270, bottom-left | 2-3 |

`connector-map-faders-labeled.csv` has the raw rows. Slots repeat across module kinds
at the same physical connector+rotation (e.g. bottom-right rot0: knob 1-1-3,
keys vertical 1-3-4, faders rot270 1-3-4), confirming the connector's port set is
shared and the module kind disambiguates the footprint.

## Caveat: rotation labels are session-relative

The rot0/90/180/270 labels above are relative to each sweep's starting orientation,
not an absolute reference. Before DS-112 implementation, redo one reference sweep per
module kind with the module's corner indicator in a fixed standard position, and
re-anchor all tables to it.

## Roller-module sweep (2026-11-27)

Probe: 2xRoller (`2516:0204`), 18 seatings logged. The 180 round seated nothing. The
final 270 round described 9 seatings but only 7 distinct paths logged (the repeated
"top-left" and one middle-left variant did not produce new rows) — alignment of the
last rows is best-effort, see caveat above about session-relative rotations.

| seating | slot |
|---|---|
| upright (corner TR), left | 1-2-1 |
| upright, left + fader space left | 4-4 |
| upright, middle-left | 4-3 |
| upright, middle-right | 1-3-4 |
| upright, right + fader space | 1-2-3 |
| upright, full right | 3-1 |
| rot90cw, left-center + roller space top | 1-2-2 |
| rot90cw, same but right | 4-1 |
| rot90cw, bottom-left | 4-2 |
| rot90cw, bottom-middle | 3-3 |
| rot90cw, bottom-right | 1-4-1 |
| rot270, top-left | 1-4-2 |
| rot270, top-right | 1-3-1 |
| rot270, middle-right + fader space top | 1-3-3 |
| rot270, middle-right + fader space bottom | 1-1-4 |
| rot270, bottom-right | 2-1 |
| rot270, bottom-left | 3-2 |
| rot270, middle-left + fader space | 3-3 |

Cross-checks: 3-3 is the reference unit's roller slot; 1-1-4 was this deck's shipped
roller slot (appears at rot270 middle-right + fader space bottom).
`connector-map-rollers-labeled.csv` has the raw rows.

## Reference (rot0) anchors per module — 2026-11-27, base flat, corner indicator in a fixed standard position

| module | reference seating | slot (rot0 anchor) |
|---|---|---|
| knobs (0202) | top-left connector, corner indicator TR | 1-2-3 |
| keys (01fe) | bottom-right, logo facing user, corner TL | 1-3-4 |
| faders (0200) | bottom-right ("right"), vertical, corner TR, drag-right=100% | 1-1-3 |
| rollers (0204) | right edge, full height, corner TR | 1-3-4 |
| dial (0206) | bottom-right, corner TR | 1-1-3 |

All earlier sweep rotation labels should be re-anchored to these per-module rot0
slots. `connector-map-ref-labeled.csv` has the raw rows.

## Placement matrix (DS-122)

2026-11-28. `placement-matrix.json` maps every observed `(module_kind, slot)` seating of
the five labeled CSVs to its placement on the base's flat 6x4 cell grid:`"<kind>@<slot>": {"col", "row", "rot" (or "rotations"), "confidence"}`. The
consumer-facing semantics of this file — connector cell = the module's outward corner,
the cross-position corner-indicator rule, tile rotation, the vertical transpose, and how a
reconnecting module takes over its cell — are specified in `docs/contracts/placement.md`
(DS-133); `validate_matrix.py` (stdlib only) re-checks the file against the CSVs and this
README:

    $ python3 docs/discovery/salon-001/validate_matrix.py
    placement-matrix.json: 135 entries; per kind {'dial': 27, 'faders': 27, 'keys': 27, 'knobs': 27, 'rollers': 27}; confidence {'derived': 51, 'derived-arithmetic': 77, 'verified': 5, 'verified-camera': 2}
    grid 6x4; ref anchors from README: dial@1-1-3, faders@1-1-3, keys@1-3-4, knobs@1-2-3, rollers@1-3-4
    PASS: schema ok; ...; DS-138: all 5 kinds x 27 connector slots covered, derived-arithmetic entries on their arithmetic cells, deck-map pins exact

### Derivation method

- Grid: 6 cols x 4 rows, (0,0) top-left as seen by the user facing the deck flat
  (`deck-map.svg` is drawn in this view). The six labeled connectors of the SVG sit on the
  top/bottom edges and map to cells: top-left (0,0), middle-top (3,0), top-right (5,0),
  bottom-left (0,3), bottom-middle (3,3), bottom-right (5,3).
- `(col, row)` is the **connector cell** of the slot — fixed per slot, which is why a slot
  observed at several rotations keeps one (col,row) and lists `rotations` instead of `rot`.
- `rot` is the absolute module rotation, re-anchored to the reference sweep (the ref slot is
  rot 0) per the caveat above that session labels are relative. The per-kind anchors found in
  the sweeps: knobs ref 1-2-3 = "top-left rot0", so session rot0/90/180 -> 0/90/180; keys
  ref 1-3-4 = "bottom-right, keys vertical", so vertical/rot90cw/rot270 -> 0/90/270; faders
  ref 1-1-3 = "rot180, right", so upright/rot180/rot270 -> 180/0/90; rollers ref 1-3-4 =
  "upright, middle-right", so upright/rot90cw/rot270 -> 0/90/270; dial has only the ref row
  1-1-3 -> 0. Positive rotation is CCW everywhere (the knob sweep's convention, deck-map.svg
  header "per module rotation (CCW)", `docs/contracts/placement.md` §3; CW-positive render
  APIs such as SVG/CSS `rotate` apply `-rot`); the per-session direction differences are
  absorbed by the ref anchor — the connector cell below was chosen to satisfy the
  cross-position rule, which pins the direction.
- Cross-position rule: the corner indicator sits diagonally across from the connector, so
  the connector cell is the module corner nearest the deck center. From the reference table
  the indicator corner at rot 0 is TR for knobs/faders/rollers/dial and TL for keys, so the
  connector sits at the opposite corner of the rot-0 footprint (BL resp. BR); at rotation r
  it sits at that corner turned by r, and the footprint extends away from it. Rows labeled
  with a deck-map connector name use that connector's cell (the knob sweep's table is
  literally "connector (flat base)"); rows whose labels describe the module (keys
  rot90/rot270 "left side"/"full right", faders upright "right edge" vs "full right" — the
  latter hangs over the edge at cell (6,0), like the documented over-edge connectors
  1-1-1/1-2-4 — and the rollers rows) get the connector cell from that seating.
- Footprints at rot 0 (owner-measured): keys 4x3, knobs 2x2, dial 2x2, rollers 1x4, faders
  2x4. Modules may overhang the base edge but keep >= 1 cell on the grid; the validator
  checks this for every rot candidate of every entry.

### Confidence flags

- `verified` (5 entries): the reference-sweep slots — knobs@1-2-3 (0,0) rot 0, keys@1-3-4
  (5,3) rot 0, faders@1-1-3 (5,3) rot 0, rollers@1-3-4 (5,3) rot 0, dial@1-1-3 (5,3) rot 0 —
  each matches the README reference table's seating, slot and corner indicator.
- `verified-camera` (2 entries): `rollers@1-1-4` (0,3) rotations [90,270] and `dial@1-3-4`
  (5,3) rot 0, corrected from the DS-124/SALON-003 webcam evidence (next section).
- `derived` (51 entries): every other sweep row.
- `rollers@3-3` was logged twice (rot90cw "bottom-middle" and rot270 "middle-left + fader
  space"); the README warns the last rollers round is best-effort, so the entry keeps the
  rot90cw connector cell (4,3) and lists `"rotations": [90, 270]`.

### DS-172 rotation pins (2026-11-29, owner ground truth, no camera)

Ticket `docs/tickets/2026-11-29-ds172-matrix-rot-audit.md`. The owner rotated the keys
module 90 deg and seated it on the TOP edge (slot `1-3-2`, connector cell (5,0)); with the
old `"derived"` rot 0 the keys screen rendered pointing LEFT (salon pushes CW
`(rot-90)%360`: rot 0 -> 90 CCW = left). **keys@1-3-2 is rot 90** (pushed 0 = upright),
now pinned in `tools/gen_placement_matrix.py` (`OWNER_ROT_PINS`, confidence `verified`).
Cross-slot arithmetic agrees: `keys@1-3-4` (bottom-right r90 port) is verified rot 90, and
slot `1-4-3` is the top-right r90 port (`knobs@1-4-3` = 90), so **keys@1-4-3 is rot 90**
too (was derived-arithmetic rot 0; pinned, keeps confidence `derived-arithmetic` + `source`).
The DS-143 outward-corner rule is relaxed for the pinned cell (`PINNED_CELLS`): at top-row
cells the indicator can sit at the cell's center-facing corner (diagonally opposite the plug
at the deck-edge corner) — the horizontal-edge reading was taken under the mirrored camera.
Audit of all 135 entries (invariant + verified refs + owner GT + cross-slot): no other
entry changed. Stale-salon hypothesis disproved: salon `:8766/state.json` matched the
daemon placement (source=event) at every sampled rev.

### Disagreements with upstream `slots.generated.json`

- Upstream encodes the same connector slots but on a 4x6 **portrait** grid (vertical base)
  with clockwise rotations and its own 180-degree board flip (`prototype/tools/gen_slots.py`
  in hubdeck-upstream). Transposing it to our flat grid and trying all dihedral mappings and
  both rotation-chirality flips, at best 4 of the 56 shared keys agree with our CSV-derived
  matrix — its placement model is broken for our deck, as the owner said. Our CSVs win.
- Upstream's `verified` flags mark the **reference unit's** slots (knobs@1-4-3, keys@2-3,
  rollers@3-3, dial@1-3-4, faders@1-1-3), which differ from our ref-sweep anchors for
  knobs/keys/rollers/dial (1-2-3, 1-3-4, 1-3-4, 1-1-3). Note `crates/ds-vdev/src/hub.rs`
  `reference_slot()` currently encodes the reference-unit values for keys/rollers/dial
  (2-3, 3-3, 1-3-4), disagreeing with `connector-map-ref-labeled.csv` for those kinds.
- 21 upstream entries hang outside its own 4x6 grid (negative cols, marked `derived`); every
  entry of our matrix keeps >= 1 cell on the 6x4 grid (validator check). knobs@3-4 is
  observed in our knob sweep but absent from upstream's table entirely.

### Camera-verified corrections (SALON-003 / DS-125, 2026-11-28)

The webcam facing view of the physical deck (current seating: keys `2-2` top-left,
knobs `1-4-3` top-right, rollers `1-1-4` bottom-left horizontal, dial `1-3-4`
bottom-right, faders unplugged) confirmed `keys@2-2` and corrected two entries, now
`confidence: "verified-camera"` with a `source` note (see `verification-ds124.md`):

- `rollers@1-1-4`: was (2,2) rot 270 from the best-effort last rollers round; camera
  shows connector cell (0,3), cells c0-3 r3 horizontal → now (0,3), rotations [90, 270].
- `dial@1-3-4`: was missing (the dial sweep logged only the ref row); camera shows
  connector (5,3), cells c4-5 r2-3 → added as (5,3) rot 0.

### Not placed confidently

- `rollers@3-3`'s second observation (rot270 "middle-left + fader space") does not yield the
  same connector cell as its rot90cw row; it is kept only as a `rotations` candidate at (4,3)
  per the README best-effort note on the last rollers round.
- faders upright "right edge" (1-2-2, cell (5,0)) vs "full right" (2-4, cell (6,0)): the
  README notes one upright position was described twice; the two are distinguished only by
  the over-edge reading of "full right" — both `derived`.
- keys vertical rows use the deck-map connector cells (e.g. keys@2-2 at (0,0), footprint
  overhanging the top-left corner with 1 cell on grid); the alternative on-deck reading
  would put the connector at the inner corner (3,2). Both satisfy the cross-position rule;
  the connector-cell reading matches the knob sweep's "connector (flat base)" table, and
  the camera confirmed keys@2-2 at (0,0) fully on-deck (corrections section above).

## Vertical-orientation mapping, camera-verified (DS-137, 2026-11-28)

While the base was upright (`orientation: "vertical"`, live daemon rev 813516), the
webcam (`/dev/video1`, raw frame = facing view — the fixed background matches the
flat-era capture at rotation 0) showed the deck **6 cols x 4 rows landscape** in the
facing view, with the connected `dial@1-2-3` at facing-view top-left (0,0) and
`knobs@4-4` at facing-view bottom-left (0,3) — the same cells as their flat matrix
entries. The webapp draws the logical grid as a 4x6 portrait, so the vertical render
is the facing view rotated 90 deg CCW, and the camera-correct mapping is
`(col,row) -> (row, 5-col)` with `rot -> (rot+90) % 360` (was: plain transpose
`(row,col)` keeping rot, which put `knobs@4-4` at the render's top-right while the
camera showed it bottom-left). Implemented identically in `tools/placement_solver.py`
(`map_cell`/`map_rot`) and `clients/preview-web/app.js` (`mapCell`/`mapRot`); tests
assert the camera anchors (see `ds137-README.md`, `ds137-sidebyside.jpg`, captures
`ds137-cam-raw*.jpg`, webapp shots `ds137-webapp-live-*.png`).

## Matrix coverage from slot arithmetic (DS-138, 2026-11-28)

`placement-matrix.json` now covers every reportable `(kind, slot)` pair — 5 module
kinds x the 27 connector slots (the 28 SALON-001 port paths minus the base MCU
`1-4-4`) = 135 entries — regenerated reproducibly by `tools/gen_placement_matrix.py`
(stdlib): connector cells derived from `Slot::position()` (`crates/ds-device/src/
slot.rs`), pinned by `deck-map.svg` (TL (0,0), MT (3,0), TR (5,0), BL (0,3), BM (3,3),
BR (5,3)), the camera-verified entries and the unanimous swept cells. Swept entries
(verified / verified-camera / derived) are preserved verbatim; the 77 added entries
carry `confidence: "derived-arithmetic"` with the rotation family of the same kind at
the same connector. `validate_matrix.py` accepts the new confidence and checks the
full coverage + arithmetic cells. Evidence: `ds138-coverage.txt`,
`ds138-gen-report.txt`, `ds138-README.md`. Both copies
(`docs/discovery/salon-001/placement-matrix.json`, `clients/preview-web/
placement-matrix.json`) are kept in sync by the generator.

## Rotation re-anchor from the physical invariant (DS-143, 2026-11-29)

The `rot` values inherited from the sweep labels were session-relative (the caveat
above), anchored by "ref slot = rot 0" — that anchor is what put the knob module's
corner indicator on the wrong corner (live repro: `knobs@4-4`, base horizontal,
rendered the knob triangle 180° off). DS-143 re-derives every entry's rotation from
the physical invariant instead: the corner indicator (fixed standard per kind at
rot 0 — knobs/faders/rollers/dial TR, keys TL) must sit at an **outward corner of
the connector cell** (the connector cell is the module's outward corner; the plug
sits diagonally opposite at the center-nearest corner), i.e.
`rot_corner(I0[kind], rot) in outward_corners(col, row)` — for grid-corner cells the
two corners of the cell's horizontal deck edge, for ambiguous (edge-middle/interior)
cells any corner keeping >= 1 footprint cell on the base
(`outward_corners`/`invariant_rots` in `tools/gen_placement_matrix.py`).
`gen_placement_matrix.py --check` audits all 135 entries against it (40 violations in
the pre-fix matrix, 51 rotations re-anchored, e.g. `knobs@4-4: 90 -> 180`);
`validate_matrix.py` check 6 enforces it (135/135). The solvers
(`tools/placement_solver.py` `top_left_from_connector`, `clients/preview-web/app.js`
`topLeftOf`) classify corner vs edge-middle connectors by the grid perimeter (the
old center-comparison misclassified middle-top (3,0) / middle-bottom (3,3) as deck
corners) and place the indicator corner at edge-middle cells when it keeps the
footprint on the base; square 2×2 modules prefer the matrix-listed rotation among
their in-place candidates. Camera spot-check of the live config
(keys@1-3-2, dial@1-2-3, knobs@4-4, rollers@4-2, horizontal) matches the render
cell-by-cell and rotation-by-rotation. Evidence: `ds143-README.md`,
`ds143-audit.txt`, `ds143-cam-live-raw.jpg`, `ds143-cam-live-facing-annotated.jpg`,
`ds143-webapp-live-before.png`, `ds143-webapp-live-after.png`, `ds143-sidebyside.jpg`.

## Camera-verified rollers correction + consumer rotation (DS-146, 2026-11-29)

Fresh `/dev/video1` frames (raw layout identical to `ds143-cam-live-raw.jpg`, so the
live seating is unchanged: keys@1-3-2, dial@1-2-3, knobs@4-4, rollers@4-2, base
horizontal) show the physical rollers module **fully on the bottom row**: its left
end cap sits at the col-2 boundary (aligned with the keys module's left edge) and
it is 4 cells long, ending at the base's right edge — cells (2,3)-(5,3). The old
entry `rollers@4-2` (connector cell (3,3) rot 90, derived) rendered it at cells
(3,3)-(6,3), hanging col 6 off the 6-wide grid. Corrected to **(2,3) rot 90
`confidence: "verified-camera"`** (consistent with the rollers sweep's
"rot90cw, bottom-left" reading); `tools/gen_placement_matrix.py` now documents
that a kind may override the slot-canonical connector cell from camera evidence
and preserves such entries on regeneration. The rotation audit of the live slots
vs the camera (`ds146-audit.txt`): keys@1-3-2 rot 0 (logo upright in the facing
view), dial@1-2-3 rot 0, knobs@4-4 rot 180 (LED ring pair at the module's bottom)
all match — only the rollers cell was wrong. The preview webapp now also draws the
knob **LED ring as segments** (24-segment `stroke-dasharray` ring + value arc +
min-stop dot) inside the module-local rotated group, so the knob module's rot is
visible in any orientation (vdev-verified at rot 90/180 and under a vertical base,
where DS-137 maps rot +90). salon-deck (branch `salon-002-ds112-port`, commit
199982a) got the same solver port (DS-137 `map_cell`/`map_rot`, DS-143 `pref`)
and now rotates the dial screen by the dial module's rot and the panel by the
keys module's rot; its live `/state.json` matches the webapp and the camera.
Evidence: `ds146-README.md`, `ds146-audit.txt`, `ds146-cam-live-*.jpg`,
`ds146-cam-live-facing-annotated.png`, `ds146-webapp-live-{before,after}.png`,
`ds146-sidebyside.jpg`, `ds146-vdev-*.png`; salon-deck: `docs/evidence/ds-146/`.
