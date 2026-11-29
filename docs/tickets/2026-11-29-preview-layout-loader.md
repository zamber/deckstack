# Ticket DS-148 — preview webapp: reduce whitespace around the main view + loading indicator

**Status: implemented** (2026-11-28, 208006e): width-filling deck map, loader overlay, load marks, flash-free module renders, dial frame centered.

Date: 2026-11-29. Type: client UX. Owner: main view wastes whitespace around the deck;
page "loads for ever" after open with no feedback while it queries state/waits for WS.

## Task

1. clients/preview-web layout: make the deck map fill the available width better (the
   #deck svg is full-width but the page grid leaves big side margins; tighten
   .deck-wrap/grid, center, max-width tuning), keep responsive.
2. Add a visible loading/connecting state: spinner/"connecting to daemon…"/"waiting for
   state…" overlay in the deck pane until preview.hello + first snapshot arrive, then
   fade; also show rev/last-event age so staleness is visible. Measure time-to-first-
   paint and time-to-first-frame; investigate anything >1 s (e.g. slots/placement
   fetch, snapshot wait) and fix the cheap wins.
3. Bump ?v=; node --check; e2e_vdev.py + ds141_fps.py still green; screenshots ds148-*.

## Links
DS-121, DS-126, DS-131, DS-144.
