# Ticket DS-144 — stream backlight/LED state to preview consumers

**Status: implemented** (2026-11-28, 768a27d): backlight/LED state streamed to preview consumers and rendered in the webapp; evidence `docs/discovery/salon-001/ds144-*`.

Date: 2026-11-29. Type: feature. Owner: "preview does not stream the backlight on any
control surface — we should have that streamable too".

## Task

1. Check what /preview already exposes for backlight/LED: /controls/<kind>/led and
   /controls/base/led state + any backlight values in /preview/api/state; check
   docs/contracts/preview.md + state.md. If LED/backlight changes are not in the WS
   event stream (or not in the state snapshot), add them: subscribe paths
   /controls (already) — verify events like deck/control/.../led and backlight topics
   flow; if a topic family is missing from the router, add it
   (crates/ds-daemon/src/router/) with tests.
2. Webapp: render live LED/backlight on the deck map control surfaces (knob rings,
   fader slot glow, dial ring, base slab glow) and in the inspector, updating over WS
   (no reload). Bump ?v=.
3. Optionally extend the `frame` op? Only if backlight has a visual frame — probably
   not; state events suffice.
4. Tests: cargo test -p ds-daemon (router/preview), e2e_vdev.py still 15/15, evidence
   screenshots under docs/discovery/salon-001/ (prefix ds144-), vdev + live read-only.

## Links
DS-113, DS-121, DS-126, DS-131, SALON-003.
