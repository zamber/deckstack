# Ticket DS-147 — is the base rim backlight segmented (full-circumference RGB)?

Date: 2026-11-29. Type: research + feature if supported. Owner: "the rim backlight
isn't segmented? I thought we can do full RGB however we want on the full
circumference".

## Task

1. Research the hardware capability: upstream PROTOCOL.md (/var/home/catwars/repos/
   hubdeck-upstream/PROTOCOL.md) + crates/ds-protocol + crates/ds-device — does the
   base MCU expose per-segment rim LEDs (e.g. N zones around the circumference) or one
   RGB zone? Check feature reports / led control paths (/controls/base/led today is one
   {mode,color,brightness}). Look for zone counts in the protocol docs and any
   firmware feature ids.
2. If segmented: expose zones in state (/controls/base/led/zones or similar), router
   topics, preview contract, webapp render (rim segments around the slab), tests.
   If not supported by firmware: document that clearly (contract + ticket close with
   evidence), so consumers don't expect it.
3. vdev: extend to serve zone state if segmented. Evidence ds147-*.

## Links
DS-144, DS-113, upstream PROTOCOL.md, SALON-001.
