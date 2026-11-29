# DS-147 verification — is the base rim backlight segmented RGB?

Date: 2026-11-29 (01:40–01:45 UTC). Verifier: Mistral Vibe (deckstack repo, branch
main). Ticket: `docs/tickets/2026-11-29-rim-segmented-rgb.md`.

**Verdict: NO — the base rim is a single addressable RGB zone.** The strip physically
has many LEDs, but neither the firmware nor the official SDK exposes per-segment
addressing. Task branch (3) applies: document the single-zone reality and close the
ticket. No state/router/preview/webapp/vdev changes were needed (they already model
one zone).

## 1. Protocol ground truth (upstream PROTOCOL.md, verified on hardware by the owner)

- `:38` — M0 LED addressing limits: the official M0 SDK (`Adjust_LED_Color_CM_M0`)
  accepts **target 0 = base with index 0 only (`FF` rejected)**, 1 = faders 0-4 or `FF`,
  2 = knobs 0-2 or `FF`; the SDK has no other LED command (color, mode, brightness,
  speed only) → "single LEDs inside a knob ring are not addressable through any known
  command".
- `:37` — LED effects, verified on the deck 2026-10-11: the base edge at index 0 works
  with static/breathing/wave, and mode 8 "water" "runs a pattern along the strip … so
  the edge **has many LEDs, addressed only as one**; index `FF` is ignored by the
  base".
- `:268` — "**No known way**: single LEDs inside a knob ring or along the base edge
  (the hardware has many, its 'water' mode lights them in turn, but no SDK function
  addresses one). Probing unknown commands is not done (firmware risk)."
- `:152,154` — owner's deck diagnostics 2026-11-02 (every M0 feature read): base
  `0x32` brightness → `64`, `0x34` LED mode → `09` — **one byte each, "one per
  light"** — vs faders `64 64 64 64 64` / `09 09 09 09 09` (five lights). The base
  firmware itself counts one light.

So: many physical LEDs around the rim, **one controllable zone** (group 0, index 0).

## 2. deckstack code agrees

- `mh-protocol` `crates/mh-protocol/src/report.rs` `m0_led_address`:
  `ModuleKind::Base => Some((0, 0))` — every `LedTarget` (incl. `All` = `0xFF`)
  collapses to group 0 / index 0, i.e. the wire report is always
  `02 2D 00 00 R G B <save>`. Re-exported via `crates/ds-protocol/src/lib.rs:47`.
- `crates/ds-daemon/src/led.rs:262-276` — `DeviceAction::BaseLed` sends
  `ds_protocol::led_{mode,color,brightness}(ModuleKind::Base, LedTarget::All, …)`;
  one zone per write, rate-capped with the other M0 modules.
- `schemas/state.json:37` — `"base": {"$ref": "#/$defs/ledControl"}`: a single
  `{led:{mode,color,brightness}}`-shaped object, not a zone map (knobs/faders/rollers
  are the indexed maps).
- `crates/ds-state/src/path.rs:184` — write path accepts `base` as a single control.
- salon-deck drives the rim as one path: `salon-deck/salon_deck.py:488`
  `plan = [("/controls/base/led", led)]` with one `{mode,color,brightness}`.

## 3. Live deck, read-only (release daemon `hid:`, socket `/run/user/1000/deckstack/daemon.sock`, 2026-11-29)

The owner was physically rotating modules during the run; the base flapped
connected/disconnected in `/devices` (watched only, nothing written). Captures:

```
$ ds get /controls/base/led --compact --json
{"path":"/controls/base/led","rev":1017576,"value":{"brightness":55,"color":"#2e3548","mode":"static"}}
(earlier: rev 1014972 {"brightness":37,"color":"#2f3548","mode":"static"})
→ always ONE {mode,color,brightness} object, never a zone array.

$ ds describe /controls/base/led   → schema {"properties":{"base":{"$ref":"#/$defs/ledControl"}}, …}
→ /controls/base is a single ledControl, not a map.

$ ds get /devices --json
"MHBS01AA461251603330": {"kind":"m0-base","slot":"1-4-4","pid":502,"position":79,"orientation":"horizontal",…}
→ the base MCU is the single M0 base device (PID 0x01f6).

$ ds-vdevctl --socket /tmp/ds121-demo/vdev.sock reports | head -1
base pid=0x01f6 out_len=64 feature_len=32 input_tag=0x2b software_mode=false backlight=50 frames=[] slot=1-4-4 position=79
→ vdev models the base as one M0 module with one LED surface; no zone state needed.
```

Raw HID note: a second-process feature read (GET_FEATURE 0x32/0x34/0x36) on the base
could not be opened while the daemon holds the interface via libusb (busy; the base
has no hidraw node), so no fresh raw feature bytes were taken — the on-device feature
evidence is the owner's 2026-11-02 diagnostics in `upstream/PROTOCOL.md:145-160` (base
`0x32`→`64`, `0x34`→`09`, single byte each), plus today's read-only `ds get` above.
Reads only; no report was ever written to the live deck.

## 4. Camera captures (webcam /dev/video1, ffmpeg 1 frame)

- `ds147-rim-camera-1.jpg`, `ds147-rim-camera-3.jpg` — raw frames; `ds147-rim-camera-2-boosted.jpg`
  (eq brightness+0.25). The camera is aimed at the keys module (15 keys lit) with the
  knobs module's green LED rings at bottom right; the base rim edge itself lies outside
  the camera frame, so these captures are context only — they show the module LEDs
  (knob rings visibly multi-LED but uniformly green = one zone per knob) and that no
  host-driven segmentation is visible anywhere. The rim's single-zone behaviour on the
  physical strip is documented by the owner's 2026-10-11 step-by-step test
  (`upstream/PROTOCOL.md:37`).

## 5. What changed

- `docs/contracts/state.md` §1: `/controls/base/led` listed + "Base rim backlight is
  a single LED zone (DS-147)" note with citations — consumers must not expect
  per-segment rim paths; preview renders the rim as one uniform glow (DS-144).
- `docs/tickets/2026-11-29-rim-segmented-rgb.md`: Resolution section (verdict + evidence
  + close).
- No changes to `schemas/state.json`, router topics, preview contract, webapp, ds-vdev,
  or the daemon: they already model the base LED as one zone, which matches the
  hardware. No tests added (no behavior change); existing LED-lane tests
  (`crates/ds-daemon/src/led.rs:467` `base_led_colour_only_change_sends_one_report`)
  already pin the single-report-per-zone behaviour.
