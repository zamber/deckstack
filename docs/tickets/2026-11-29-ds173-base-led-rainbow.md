# Ticket DS-173 — base rim shows rainbow cycle instead of ambilight-measured color

Date: 2026-11-29. Type: bug (live deck visuals). Status: **In progress**.

## Symptom (parent live read, 2026-11-29 ~19:57 CET)

`/preview/api/state` on the live daemon: `controls.base.led` is **null**,
`controls.dial.brightness = 23`, `controls.keys/0/brightness = 23`, knobs LEDs
set. The `ds-antilight` (helper) journal is silent, which is correct
change-only logging (DS-165), not a stall. The base firmware therefore falls
back to its default rainbow cycle instead of the ambilight-measured color.

## Root cause

The worktree helper config
`/var/home/catwars/repos/salon-deck-ports/salon-002-ds112-port/config/ambilight.json`
has exactly ONE assignment (knobs, `by_distance_to:dial`). No assignment
targets `kind: "base"`, so the helper never writes `/controls/base/led` and
the base rim keeps its firmware default (rainbow cycle).

Secondary (DS-164 follow-up): with `ambilight.backend = "ds-antilight"`,
salon-deck's hue/screen/auto mode code still writes `/controls/base/led`
in-app (`ColourWriter.write_frame` always plans the base LED), which would
fight the helper once the helper owns the base LED.

## Task

1. Ticket this file (deckstack main), then work in the salon worktree
   `salon-deck-ports/salon-002-ds112-port` only.
2. `config/ambilight.json` + `deck_ambilight.DEFAULT_ASSIGNMENTS` (the file is
   generated from it; keep both in sync): add an assignment targeting the
   base, e.g. `{"frame": "keys", "mode": "average", "brightness": "peak",
   "selector": {"kind": "base"}}` (base follows the keys panel, the main
   screen; band columns must match the target count, and the base selector
   resolves to exactly one path, so use a single-color mode). Keep the
   existing knobs assignment. `targets` must then include `keys`.
3. `salon_deck.py`: when the ambilight backend is `ds-antilight`
   (`not ambilight.owns_capture`), `ColourWriter.write_frame` must skip all
   LED-path writes (`/controls/base/led` and the `led_zones` paths); the
   helper owns all LED paths. Screen brightness paths stay as they are.
   Add a unit test.
4. Validate the new config read-only against the live daemon with the real
   release binary: `target/release/ds-antilight --dump-config` and
   `--resolve` must show the base selector resolving to `/controls/base/led`.
5. Restart ONLY the helper unit (`ds-antilight.service` user unit; never
   `deckstack.service`). Read-only verify via `/preview/api/state`:
   `controls.base.led` becomes a real `{mode, color, brightness}` object
   (not null) within ~10 s, knobs LEDs still set. Capture before/after JSON.
   Owner eyeballs that the rainbow cycle is gone.
6. Worktree tests green: `python3 -m unittest discover` + `tests/run.py`.
   Evidence in worktree `docs/evidence/ds-173/`: config diff, `--resolve`
   output, API before/after JSON, journal excerpt.

## Acceptance criteria

- `ds-antilight --resolve` (live, read-only) resolves `{"kind": "base"}` to
  `/controls/base/led`.
- After the helper restart, `/preview/api/state` shows `controls.base.led`
  as a non-null object within ~10 s; knobs LEDs unchanged in behavior.
- salon-deck with `backend = "ds-antilight"` performs zero `/controls/*/led`
  writes (unit-tested).
- Worktree `unittest discover` and `tests/run.py` green.
- No `deckstack.service` restart, no hardware access beyond LED state via
  the helper as designed; storm rules respected (hash-gated config writes,
  no per-event logging).

## File ownership

- deckstack main: this ticket file only.
- salon worktree `salon-002-ds112-port`: `config/ambilight.json`,
  `deck_ambilight.py`, `salon_deck.py`, `tests/` (new unit test),
  `docs/evidence/ds-173/`.
