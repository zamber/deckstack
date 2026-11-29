# Ticket DS-140 — deploy the DS-112 salon-deck port and prove live reaction

**Status: implemented + live verified** (2026-11-28, df25a96): DS-112 salon-deck port deployed, SALON-002 live, SALON-003 DS-128 on-deck check recorded.

Date: 2026-11-28. Type: salon-deck deployment + live verification.

## Problem

The running salon-deck service (salon-deck.service, port 8766) is OLD master
(pre-DS-112) — it does not react to orientation/reseat changes. The port lives on
branch salon-002-ds112-port (commits a91e9f8 + 63567bb, 205 tests green).

## Task

1. In /var/home/catwars/repos/salon-deck: review the branch (deck_placement.py, DS-128
   pooling) against the CURRENT live daemon (which now runs a DS-134-fixed build with
   --preview on a dynamic port — use `ds-preview-link` for port+token; read-only).
   Run tests/run.py + unittest discover — must be green.
2. Check config.json placement block defaults (preview opt-in etc.) and the systemd
   unit salon-deck.service — how does it pick the code? Switch the service to run the
   branch (e.g. point ExecStart at a worktree/checkout of salon-002-ds112-port), then
   `systemctl --user daemon-reload && restart salon-deck.service`.
3. Prove live reaction: while watching http://127.0.0.1:8766/state.json placement rev and
   the deck, the owner tilts the base / reseats a module — assert salon-deck's
   placement section updates (orientation transpose, new serial at same cell, rev bump)
   within ~2 s, no app restart. Capture evidence (state.json snapshots before/after,
   journal excerpts) under /var/home/catwars/repos/salon-deck/docs/ (or TICKETS.md SD-008
   evidence section) and reference from the ticket.
4. Rollback plan documented in case the service misbehaves (point back to master).

Constraints: never kill the deckstack daemon; salon-deck restart is in scope.
Commit salon-deck changes on the branch with trailer lines; update deckstack
docs/tickets/salon/SALON-002.md + SALON-003 status (deckstack repo, main, do not push).

## Links
SALON-002, DS-128, DS-112, DS-134, SALON-003.
