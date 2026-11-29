# Ticket DS-139 — live: reseated modules must pop into the webapp within ~2 s

**Status: verified, no fix needed** (2026-11-28, 708b643): live watch of reseat pop-in PASS; evidence `docs/discovery/salon-001/verification-ds139.md`.

Date: 2026-11-28. Type: verification + fix if needed. Owner reports reseating does not
make modules pop up in the preview (changes do propagate).

## Task

1. Confirm the DEPLOYED daemon binary is the DS-134-fixed build (compare
   /home/catwars/Applications/deckstack-0.1.0/bin/ds-daemon sha vs
   target/debug/ds-daemon build of d6b1821+; service deckstack.service). If stale, the
   owner redeploys — otherwise just report.
2. Live watch: poll /preview/api/state (token/port via `ds-preview-link`) + webapp DOM
   while the owner reseats modules; assert connected modules appear on deck (or strip
   with reason) within ~2 s of the /devices flip, WS event published, no daemon restart.
   Record timeline evidence under docs/discovery/salon-001/ (prefix ds139-).
3. If pop-in fails: root-cause in crates/ds-daemon/src/device.rs rescan path (DS-134
   fixed the enumeration diff — verify it actually fires on reseat with same serial AND
   new slot), fix + regression test, cargo test -p ds-daemon green.
4. vdev replay of the same sequence via clients/preview-web/tests/e2e_vdev.py.

Read-only on hardware. Do not restart the daemon. Commit code/evidence on main with
trailer lines; do not push.

## Links
DS-130, DS-134, DS-124, SALON-003.
