# Ticket DS-151 — Rust ambilight/backlight helper (crates/ds-ambilight)

Date: 2026-11-29. Type: feature (new crate). Status: **Implemented** (2026-11-29, `67487d6` on main): `crates/ds-antilight`/`ds-ambilight` tokio frame→LED peer over the daemon API; follow-ups landed as DS-159 (`a8b68cf`) and DS-165 (`0e76a8c`).
Origin: `docs/reviews/2026-11-29-deckstack-vs-hubdeck-architecture.md` §4 (gap 3):
salon-deck's ambilight runs video-capture → colour extraction → LED commands inside the
Python asyncio loop = the CPU strain the owner observed (DS-145 measured the debug
daemon, but the capture loop is the app's own). hubdeck's equivalent lives in the Rust
engine off the HID loop. Fix: a Rust helper that is a plain daemon peer.

## Scope

New workspace crate **`crates/ds-ambilight`** (tokio) replacing salon-deck's Python
video-capture → LED pipeline. It **never touches HID / hidraw / /dev/video***: it reads
frames and writes LED commands **only through ds-daemon** (ds-client), like every other
peer (`docs/10-architecture.md` §1: only ds-daemon opens the device).

## Task

1. New crate `crates/ds-ambilight` (tokio runtime, depends on `ds-client` + `ds-protocol`
   as needed; no hidapi/libusb dependency — add a CI/grep guard test that the crate's
   dependency tree contains no hidapi/libusb).
2. Frame sources (both, selectable by CLI arg/config):
   - **deckstack frame plane**: subscribe `/preview/ws` `frame` op (or the stream socket)
     and take the latest frame per target (keys panel / dial), and/or
   - **camera**: spawn `ffmpeg -f v4l2 -i <cam> -f rawvideo …` as a child process and read
     raw frames from its stdout pipe (the helper may *read* a camera device; it must not
     touch the deck's HID).
3. Colour extraction: average/dominant colour per band/zone (knob ring, faders, base rim),
   smoothing + rate cap; write via `ds-client` set ops to `/controls/base/led`,
   `/controls/knobs/<n>/led`, `/controls/faders/<n>/led` (the existing LED state paths,
   DS-144) and optionally `/controls/{keys,dial}/brightness`.
4. Subscribe to `deck/device/*` (connected/disconnected/orientation) so bands track the
   live deck; on disconnect of a module its LED path just stops being driven.
5. Config as data (bands, source, rate, smoothing) via CLI flags + a JSON config file;
   no presets shipped in-repo.
6. This ticket owns the **root `Cargo.toml` workspace members** edit if one is needed
   (currently `members = ["crates/*", "bins/*"]`, so `crates/ds-ambilight` is picked up
   by the glob — only touch the root manifest if the glob is not enough, e.g. a
   `default-members` or exclusion is required; coordinate by owning the file in this
   ticket's window).

## Acceptance criteria

- `cargo build -p ds-ambilight`, `cargo fmt --check`, `cargo clippy -p ds-ambilight -- -D warnings`,
  `cargo test -p ds-ambilight` green; the no-HID guard test passes.
- End-to-end on the **vdev only** (`target/debug/ds-vdevctl --socket /tmp/ds121-demo/vdev.sock`,
  preview port 39955): run the helper against the vdev daemon, push a known-colour frame
  to the keys target (`ds-vdevctl frames` or a `/controls/keys/image` color push), and
  assert the corresponding `/controls/*/led` state changes toward that colour within the
  configured rate; `ds get /controls/base/led` reflects it.
- CPU: helper stays < 5 % of one core at the configured band rate on this machine
  (measure with `pidstat`/`/proc` over 60 s on the vdev), documented in the crate README.
- Live daemon untouched: read-only verification only; never restart deckstack.service.

## File ownership (avoid parallel-agent conflicts)

- `crates/ds-ambilight/**` (new), root `Cargo.toml` (only if required, see task 6),
  `Cargo.lock` (only via building the new crate).
- **Not owned here**: `crates/ds-client/**`, `crates/ds-daemon/**`, `crates/ds-device/**`,
  `docs/contracts/**` (DS-149/DS-152), `clients/preview-web/**`, `tools/*.py`,
  salon-deck worktree (DS-150 removes the Python pipeline once this lands).

## Links

Review §4 gap 3; DS-145 (ambilight FPS, debug-vs-release measurements); DS-144 (LED
state paths + topic events); `docs/10-architecture.md` §1 (HID ownership);
`docs/contracts/preview.md` §4 (frame op); salon-deck `deck_backlight.py` /
`deck_screen.py` (the pipeline being replaced).
