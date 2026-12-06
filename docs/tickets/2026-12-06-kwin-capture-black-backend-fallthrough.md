# Ticket DS-191 — KWin `CaptureWorkspace` returns all-black: use `CaptureActiveScreen` + fall through blacklisted backends instead of re-probing the same one

- **Date:** 2026-12-06
- **Type:** bugfix (live incident: ambilight color-broken, re-probe flap loop)
- **Status: Implemented (commit ff605307983fa6a6a5c0039a81c611bad44bd108)**

## Scope

`crates/ds-antilight/**` only (plus `Cargo.lock` if a dep is added). Do not touch any
other crate, the daemon, salon-deck, or the webapp. Alpha: breaking config changes are
fine, no backwards compatibility.

## Findings (measured 2026-12-06 ~19:38 CET, Bazzite / KDE Wayland, single output DP-1 3440x1440)

`ds-antilight` flapped in a loop: `5 consecutive all-black stripe frames; tearing down
and re-probing` → `screen backend found: kwin-screenshot` → all-black again, ~1 Hz
WARN spam. Manual probes of `org.kde.KWin.ScreenShot2` (owner `:1.122`):

| method | result |
|---|---|
| `CaptureWorkspace a{sv}h` | complete buffer (stride 13760 × 1440 = 19 814 400 B, `type raw`, `format u 16`) but **100 % zero bytes** |
| `CaptureActiveScreen a{sv}h` | same reply shape, **real pixels** (15 258/19 875 sampled bytes non-zero; bottom 10 % stripe avg rgb ≈ (34,28,28)) |
| `CaptureScreen s DP-1 …` | same, real pixels |

So on this KWin build `CaptureWorkspace` is the broken method; per-screen captures
work. Reply metadata is identical for all three (`format u 16` = QImage
`Format_RGBX8888`, little-endian byte order B,G,R,X — the existing BGRA→RGB swap
`[p2,p1,p0]` in `kwin_stripe_frame` is still correct for the color channels).
`ds get /controls/base/led` was `#020202` (black) during the incident, matching the
all-black frames.

## Task

1. **KWin method selection** (`source.rs`): default the KWin backend to
   `CaptureActiveScreen` (active output = the monitor the deck sits under).
   New config key `screen.kwin_method`: `"active-screen"` (default) |
   `"workspace"` | `"screen:<output-name>"` (e.g. `"screen:DP-1"`). Validate at
   config load; reject unknown values. `--dump-config` shows the default.
2. **Backend fallthrough on persistent black** (`source.rs`): when the DS-189
   black-streak fires, put the *current* backend on a blacklist for
   `screen.blacklist_secs` (default 300 s) and re-probe **skipping blacklisted
   backends** — i.e. the candidate list from `detect_backend` minus blacklisted
   entries, in the same order (Wayland: kwin → pipewire; X11 session: x11grab;
   on Wayland never fall through to x11grab — XWayland root is black, keep the
   existing `has_display`-and-X11-session semantics). A backend whose blacklist
   expires becomes eligible again. If no unblacklisted candidate remains, keep
   re-probing on `reprobe_secs` (all backends blacklisted) and log that state once
   per `blacklist_secs` window, never per tick.
3. **"Found" means non-black**: only log `screen backend found: …; re-probing
   stops` and call `probe.mark_found()` when the backend has produced a frame with
   stripe luminance ≥ `BLACK_LUM`. While frames are black the source stays in
   "probing" state for logging purposes (but keeps sampling the running backend —
   do not tear down more often than the black-streak requires).
4. **Log rate limiting (stormguard rule, DS-163..166)**: the
   `N consecutive all-black stripe frames` WARN fires at most once per 60 s per
   backend (the streak itself is still tracked every frame). All transitions
   logged once. No per-frame, per-event logging anywhere in the loop.
5. Docs: `crates/ds-ambilight/README.md` (new `kwin_method`, blacklist behavior,
   backend order) and the config schema section; `docs/contracts/consumers.md` only
   if the LED semantics change (they should not).

## Acceptance criteria

- Unit tests: `kwin_method` parsing/validation; blacklist add/expiry/skip logic
  (pure struct, e.g. `Blacklist { backend, until }`); fallthrough order when the
  first backend is blacklisted (kwin blacklisted on Wayland → pipewire candidate);
  WARN rate-limit gate (injectable clock or counter); `kwin_stripe_frame` unchanged
  and still covered.
- Integration: existing vdev tests stay green; add one using the
  `DS_AMBILIGHT_SCREEN_CMD` test hook emitting black frames then non-black frames to
  prove the blacklist advance + "found only on luminance" behavior end-to-end
  through `ScreenSource::sample`.
- Live (verify agent, separate step): deploy release binary, restart
  `ds-antilight.service`, confirm via journal one `screen backend found` line and
  **no** flap loop, and `ds get /controls/base/led` reflects actual screen content
  (non-black while the desktop shows content).
- Gates: `cargo fmt -p ds-antilight --check`,
  `cargo clippy -p ds-antilight --all-targets -- -D warnings`,
  `cargo test -p ds-antilight` all green; workspace `cargo check` still compiles.

## File ownership

`crates/ds-antilight/**`, `Cargo.lock` (only if deps change). Nothing else.

## Links

- DS-188 (KWin capture landed as `CaptureWorkspace`), DS-189 (re-probe on missing /
  all-black), DS-163..166 (storm safeguards: never log per event),
  `crates/ds-antilight/src/source.rs` (`ScreenSource`, `Reprobe`, `ProbeState`,
  `KwinShots`, `detect_backend`).
