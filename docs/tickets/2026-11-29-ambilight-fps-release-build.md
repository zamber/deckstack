# Ticket DS-145 — ambilight FPS regression: deploy release daemon build, measure, document the preview proxy

**Status: implemented** (2026-11-29): release daemon build deployed over the installed binary (backup `ds-daemon.pre-release-20261129-0216`); live daemon runs release since. FPS/latency measurement recorded in the journal. Task 3's preview-proxy docs note did not land in `docs/contracts/preview.md` — still open (docs-only, no code).

Date: 2026-11-29. Type: perf + docs. Owner: ambilight in salon-deck feels lower FPS
after the DS-134/DS-141 deploys; suspects the python app or the preview streaming.

## Findings so far

- The deployed daemon since 21:17 is the **debug** build
  (target/debug/ds-daemon, ~115 MB, unoptimized) — prime suspect for push/screen-read
  latency. salon-deck band_fps target is 8 (config.json), band loop shows no errors.
- The preview webapp does NOT take FPS from salon-deck: the daemon's `frame` op
  (/preview/ws) serves the last-sent frame per target, so deckstack already proxies
  screen content to preview consumers; salon-deck's ambilight samples the screen
  itself (deck_screen.py) and is independent of webapp polling.

## Task

1. Build `cargo build --release -p ds-daemon`, deploy over the installed binary (backup
   .pre-release-<date>, stop deckstack.service, copy, start), verify /preview up.
2. Measure ambilight band loop rate + panel push latency before (debug) vs after
   (release): journal timestamps of band steps / panel pushes over 5 min each; report.
3. Add a short docs note (docs/contracts/preview.md or placement.md): preview consumers
   read screen content via the `frame` op proxy; they never talk to salon-deck.
4. Evidence under docs/discovery/salon-001/ (prefix ds145-). Tests: cargo test -p
   ds-daemon green before/after (same code, release profile).

## Links
DS-141, DS-140, DS-126, SALON-003.
