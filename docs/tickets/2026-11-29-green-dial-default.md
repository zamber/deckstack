# Ticket DS-170 — green dial LED default from ambilight (owner note)

Date: 2026-11-29. Type: small feature/config default. Status: **Open**.

## Context

Owner noted the dial's LED ring should default to **green** when ambilight has no
live colour for it. Checked during the DS-158..166 sweep: DS-159 (`a8b68cf`) landed
placement-aware selectors + palettes in `amblight.json` (`kind`/`slot`/`order`/
`palette`/`source_region`), but a per-kind **fallback/default colour** when no frame
region resolves is not part of that schema — `crates/ds-antilight/src/config.rs`
resolves selectors against live placement and region modes, with no "default green
for dial" hook. So this is NOT covered by DS-159; filed here.

## Task

1. Add a per-kind (or per-selector) `fallback_color` to the ds-antilight config
   schema — e.g. `{"kind":"dial","fallback_color":"#00ff00"}` — used when the
   source region yields no colour (no frame yet / target disconnected).
2. Set the owner's default: dial → green in the shipped `amblight.json` example.
3. Tests: unit test in ds-antilight for fallback resolution (no frame → fallback;
   frame present → region colour wins); `cargo test -p ds-antilight` green; schema
   validate (`sh tests/fixtures/validate.sh` if schemas change).
4. Docs: one line in the ds-antilight README/config example.

## Constraints

- ds-antilight crate + its config schema + README only (plus schemas/ if the config
  schema lives there).
- DS-163..166 storm rules: fallback evaluation is event-driven off placement/frame
  changes, never polled in a tight loop.
- vdev only for any integration test; no hardware.

## Links

DS-159 (`a8b68cf`, selectors/palettes), DS-165 (`0e76a8c`, storm-proofing),
`crates/ds-antilight/src/config.rs`.
