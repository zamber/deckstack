# Ticket DS-147 — is the base rim backlight segmented (full-circumference RGB)?

**Status: closed with evidence** (2026-11-28, c91a288): base rim backlight is a single RGB zone (hardware-limited), not segmented.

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

## Resolution (2026-11-29) — NOT segmented; ticket closed as hardware-limited

**Verdict: the base rim backlight is ONE addressable RGB zone, not segmented.** No
`/controls/base/led/zones` was added; none can be: the firmware exposes no per-segment
addressing.

Evidence (full detail + live read-only captures: `docs/discovery/salon-001/verification-ds147.md`,
captures `ds147-rim-camera-*.jpg` there):

1. `upstream/PROTOCOL.md:38` — the official M0 SDK (`Adjust_LED_Color_CM_M0`) accepts
   target 0 = base with **index 0 only** (`FF` rejected); the SDK has no other LED
   command (color, mode, brightness, speed only).
2. `upstream/PROTOCOL.md:37` — verified on the deck with the owner (2026-10-11): the
   base edge "has many LEDs, **addressed only as one**" (mode 8 "water" runs a pattern
   along the strip); index `FF` is ignored by the base.
3. `upstream/PROTOCOL.md:268` — "**No known way**: single LEDs inside a knob ring or
   along the base edge … no SDK function addresses one"; probing unknown commands is
   not done (firmware risk).
4. `upstream/PROTOCOL.md:152,154` (owner's deck diagnostics, 2026-11-02) — base feature
   `0x32` brightness → `64` and `0x34` LED mode → `09`: **one byte each, "one per
   light"**, vs `64 64 64 64 64` / `09 09 09 09 09` on the five fader lights.
5. deckstack code — `mh-protocol` `m0_led_address` maps `ModuleKind::Base` to
   `(0, 0)` for every `LedTarget` (re-exported via `crates/ds-protocol/src/lib.rs:47`;
   the daemon sends `LedTarget::All` for the base, `crates/ds-daemon/src/led.rs:262-276`),
   i.e. always `02 2D 00 00 R G B 0`.
6. Live deck, read-only (release daemon, `hid:`, 2026-11-29): `ds get /controls/base/led`
   → one `{mode, color, brightness}` object (e.g. `{"mode":"static","color":"#2e3548",
   "brightness":55}`); `ds describe /controls/base/led` → schema `"base": {"$ref":
   "#/$defs/ledControl"}` — a single object, not a zone map; `ds get /devices` → base
   `MHBS01AA461251603330` kind `m0-base` slot `1-4-4`. salon-deck drives the rim as one
   path (`/controls/base/led`, `salon-deck/salon_deck.py:488`).

What changed:

- `docs/contracts/state.md` §1: `/controls/base/led` is now listed, with the
  single-zone rule and citations (consumers must not expect per-segment rim paths).
- This ticket: closed with the evidence above.
- No changes to state schema, router topics, preview contract, webapp, or ds-vdev —
  they already model the base LED as one zone, which matches the hardware. DS-144's
  rim glow stays a uniform ring.
