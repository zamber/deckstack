# DS-144 verification — backlight/LED streaming to preview consumers + webapp rendering

Date: 2026-11-29. Verifier: Mistral Vibe (deckstack repo, branch main). Ticket:
`docs/tickets/2026-11-28-backlight-streaming-preview.md`. Scope:
`crates/ds-daemon/src/{router/,state.rs,preview.rs}`, `clients/preview-web/`,
`docs/contracts/{actions,preview}.md`, evidence captures under
`docs/discovery/salon-001/` (`ds144-*`), this document.

## 1. Audit result (what was missing)

Probed `/preview/ws` on the vdev demo (port 39955) with a raw WS client subscribed to
`/controls`, `/deck`, `/deck/control/*`, `/deck/control/*/led`, `/deck/control/*/backlight`
and drove `ds set` on every LED/backlight path:

- **Already flowing:** LED/backlight *state* changes were published on the bus as state
  events and reached `/preview/ws` subscribers of `/controls`
  (`{"op":"event","path":"/controls/knobs/0/led","rev":N,"value":{…}}`), and
  `/preview/api/state` + `preview.snapshot` already contain `/controls/{base,knobs,faders,
  rollers}/led` and `/controls/{keys,dial}/brightness`.
- **Missing:** the *topic families* `deck/control/<control>/led` and
  `deck/control/<control>/backlight` (incl. `deck/control/base/led`) did not exist —
  `topics::GESTURES` had no `led`/`backlight`, `validate_control` rejected `base`, and no
  producer ever published them, so `/deck/*` topic subscribers (bindings, preview
  consumers that subscribe topics only) never saw LED/backlight changes.

## 2. What changed

- `router/topics.rs`: new `ASPECTS = ["led","backlight"]`; `deck/control/<control>/<aspect>`
  grammar (aspect is kind-checked: `led` on base/knobs/faders/rollers, `backlight` on
  keys/dial); `validate_control` accepts `base`; `parse_control_gesture` runs the same
  checks. Tests for the new topics + rejections.
- `router/mod.rs`: new `control_aspect_event(path, value)` mapping the LED-plane /
  backlight state paths to `deck/control/<control>/{led,backlight}` topic events
  (payloads `{control,index?,led}` / `{control,key?,brightness}`; no `rev`, like every
  topic event) + tests.
- `state.rs`: the bus-publisher watcher now publishes the aspect topic event right after
  the state event of the same commit. Test: one commit on an LED/backlight path yields
  exactly one state event + one topic event on the bus; other paths yield only the state
  event.
- `preview.rs`: the `preview.hello` note now advertises `/controls` (LED/backlight state
  events) and `/deck/control/*` (input gestures + DS-144 aspects).
- `docs/contracts/actions.md` §1 and `docs/contracts/preview.md` §4 document the aspect
  topic family and the payloads.
- Webapp (`clients/preview-web`, `app.js?v=26`, `style.css?v=8`): live LED/backlight
  rendering, WS-driven, no reload —
  - deck map: base slab glow + lit rim (`/controls/base/led`), keys-panel backlight glow
    (`/controls/keys/<n>/brightness`), dial backlight halo + ring
    (`/controls/dial/brightness`), knob LED rings/halo, fader slot glow, roller fill —
    all with brightness-scaled opacity and a `ds-rainbow` gradient in rainbow mode;
  - `deckSignature`/`controlsSignature` now include the base LED, keys backlight and all
    control LEDs, so those WS events re-render (key *images* still stay out of the deck
    signature — they arrive on the frame plane);
  - aspect topic events are also applied to local state (`applyAspectTopic`), so a
    `/deck`-only subscription updates too;
  - controls panel tiles get a LED ring / slot glow / backlight bar, and their topics list
    includes the `…/{led,backlight}` aspect topics for binding matching;
  - inspector shows a light row (LED swatch with mode/color/brightness, or a backlight
    bar for keys/dial).

## 3. Test results

- `cargo test -p ds-daemon`: **228 passed, 0 failed** (3 consecutive full runs; the one
  flaky `frames::service` vdev-integration test passes in isolation with and without
  the change — parallel-load flake, unrelated).
- `python3 tests/conformance/run.py -k preview`: **17/17 OK** (read-only surface, WS
  streaming, E_SCOPE refusals, `ds-vdevctl writes` unchanged across a preview session).
- `python3 clients/preview-web/tests/e2e_vdev.py --vdev-only`: **131/131 checks ok**,
  exit 0 (15 steps incl. replug + restore; run twice — once with repo shots, once with
  `DS129_SHOTS=/tmp`). vdev reference slots restored afterwards (verified via
  `ds-vdevctl slots`).
- `node --check clients/preview-web/app.js`: OK.
- End-to-end WS probe on a throwaway daemon+vdev built from this tree (the 39955 demo
  daemon keeps its ephemeral port, so a second instance was spawned and removed after):
  `ds set /controls/knobs/0/led …` delivered BOTH
  `{"path":"/controls/knobs/0/led","rev":N,"value":…}` and
  `{"topic":"deck/control/knobs.0/led","payload":{"control":"knobs.0","index":0,"led":…}}`
  to `/controls`, `/deck`, `/deck/control/*`, `/deck/control/*/led` subscribers;
  `keys/<n>/brightness` → `deck/control/keys.<n>/backlight`, `dial/brightness` →
  `deck/control/dial/backlight`, `base/led` → `deck/control/base/led`.

## 4. Evidence (`docs/discovery/salon-001/ds144-*.png`)

- vdev (39955, webapp at 8080, modules moved to a visible config keys 2-3 / dial 1-1-3 /
  knobs 1-4-3, then restored): `ds144-vdev-00-baseline`, `ds144-vdev-01-knob-led-live`
  (`ds set /controls/knobs/0/led #ff00aa` → ring + control tile turned magenta live, rev
  advanced over WS, no reload), `ds144-vdev-02-mod-knobs-led` (close-up: rainbow + magenta
  rings), `ds144-vdev-03-backlight-base-led` (full deck: cyan base slab glow + rim, keys
  backlight glow, dial backlight ring), `ds144-vdev-04-mod-{keys,dial}-backlight`,
  `ds144-vdev-05-inspector-knob-led` (swatch row "led static #ff00aa · brightness 100%"),
  `ds144-vdev-06-full`, `ds144-vdev-07-led-restored` (all LED values restored to the demo
  set `#e4be74`/57).
- live (read-only via `ds-preview-link`, port read at run time): `ds144-live-00-baseline`,
  one reversible `ds set /controls/knobs/0/led` → `ds144-live-01-knob-led-changed` +
  `ds144-live-02-mod-knobs-led` (ring updated over WS without reload; the owner was
  concurrently driving the deck, so the ring colour drifts between samples — rev kept
  advancing), restore set applied → `ds144-live-03-restored`.

## 5. Notes / residuals

- The aspect topic events are dispatched to the binding engine like any `deck/…` topic;
  exact-topic bindings (`deck/control/keys.0/down`) do not match them, only wildcard
  patterns (`deck/control/keys/*`) would — none exist on vdev/live (audited).
- `deck/control/dial/led` / `deck/control/base/backlight` etc. are invalid topics by
  design (aspect is kind-checked), so they cannot be emitted or published.
- The vdev demo daemon (39955) still runs the previous binary; the new code path was
  proven on cargo tests, the preview conformance suite, and the throwaway instance. The
  webapp evidence on 39955 uses the state-event stream, which that daemon already sends.
