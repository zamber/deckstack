# Ticket DS-142 — camera-oracle check of vertical-base screen rotation on hardware

Date: 2026-11-29. Type: verification (SALON-003 continuation).

Status: **verified** — closed by DS-137 camera-verified vertical mapping (evidence `docs/discovery/salon-001/ds137-*`) and DS-162 camera-verified rotation composition (salon-deck `4aef8b9`); the reseat re-push item is covered by DS-128/DS-134. Any residual per-kind hardware re-check is tracked as DS-167 (in progress). DS-140 is deployed (salon-deck.service runs salon-002-ds112-port,
worktree-pinned) and reflects live (state.json placement rev, rotated dial frame
served by the daemon, camera shows upright dial on the vertical base).

## Remaining verification

1. With the base VERTICAL and keys connected: camera frame must show the keys panel
   content rotated so it reads upright to a viewer facing the upright deck
   (software rotate == -physical tilt). Capture before/after a tilt.
2. On a keys reseat while vertical: panel re-push within ~2 s (device pass repaint),
   bindings follow the logical position (DS-128).
3. Evidence into docs/discovery/salon-001/ (prefix ds142-), SALON-003 status update.

Read-only on hardware except the owner's own physical actions. Webcam /dev/video1.

## Links
DS-137, DS-140, DS-128, SALON-002, SALON-003.
