# Ticket DS-141 — measure and report screen frame-stream FPS (live + vdev)

**Status: implemented** (2026-11-28, d82098a): frame-stream FPS + event→screen latency measured (live + vdev); preview frame-op encode cached, 50 ms poll; evidence `docs/discovery/salon-001/verification-ds141.md`.

Date: 2026-11-28. Type: measurement/report (code change only if a clear win appears).

Owner: "not sure about the fps now". Measure the /preview/ws `frame` op stream:
(a) vdev demo (port 39955): frame interval + FPS for keys target over 30 s;
(b) live deck (port via ds-preview-link): same for keys and dial targets while the
owner is using the deck; (c) event->screen latency: set a control (ds set
/controls/knobs/0/led ...) and measure until the changed frame arrives.
Report numbers + method in docs/discovery/salon-001/verification-ds141.md.
If FPS is low (<15) or event latency high (>500 ms), find the bottleneck
(frame re-encode path in crates/ds-daemon/src/frames/, poll interval in app.js,
daemon push rate) and fix the cheap one. Read-only on hardware; vdev is yours.
Commit evidence on main; do not push.

## Links
DS-121, DS-126, DS-131, SALON-003.
