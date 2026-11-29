# Ticket DS-160 — salon-deck final split deploy

Date: 2026-11-29. Type: deploy. Status: **Implemented** (2026-11-29): salon-deck side `728500d` on `salon-002-ds112-port` (daemon-only placement, ds-antilight selectors, split systemd units deployed); deckstack side `3293514` (DS-158) + `a8b68cf` (DS-159) + `0e76a8c` (DS-165).
**ALPHA: no backwards compatibility** — `placement.source=daemon` with **no fallback**;
the local solver is deleted (DS-158), the ambilight backend switches wholesale to the
Rust helper. Depends on DS-149 (deployed), DS-150 (split), DS-151/DS-159
(`ds-antilight`), DS-158 (solver deletion).

## Scope

Final deploy of the decoupled salon-deck from the pinned worktree
`repos/salon-deck-ports/salon-002-ds112-port` (branch `salon-002-ds112-port`), with the
systemd user units. **Never touch `deckstack.service`** — a dedicated agent owns the
deckstack daemon this round.

## Task

1. Move the systemd unit into the worktree's config: `salon-deck.service` lives with the
   worktree (`repos/salon-deck-ports/salon-002-ds112-port/salon-deck.service`), enabled
   from there (`systemctl --user enable/link …`), replacing the old unit location.
2. Config (`config.json` in the worktree):
   - `placement.source = "daemon"` — read `/devices[*].placement` +
     `deck/device/<serial>/placement`; **no local fallback** (solver deleted, DS-158);
   - `ambilight.backend = "ds-antilight"` — ambilight runs as the separate
     `ds-antilight.service` user unit (the Rust helper, DS-151/DS-159), not in-process;
3. Add the `ds-antilight.service` user unit (worktree `packaging/` or the units dir
   alongside `salon-deck.service`), pointing at the built `ds-antilight` binary and its
   `amblight.json`.
4. Delete the local solver (`deck_placement.py`) from the worktree (DS-158 owns the
   deletion mechanics; this ticket owns the deploy state where it is gone).
5. Deploy: `systemctl --user daemon-reload`, restart **salon-deck.service** and start
   **ds-antilight.service** only. Verify live read-only (camera allowed for the owner's
   verification, no /dev/video* writes from automation), evidence under the worktree
   `docs/evidence/` (prefix ds160-): unit files, `systemctl --user status` output,
   config diff, journal excerpts of both units, camera frames, `ds get /devices`
   showing placement consumed.

## Acceptance criteria

- `systemctl --user` shows `salon-deck.service` (from the worktree path) and
  `ds-antilight.service` active; deckstack.service untouched (pid unchanged before/
  after).
- salon-deck UI renders the map from daemon placement only; reseat a module (owner,
  live) or use the vdev for the automated part and confirm the map + lights remap.
- ambilight effects visible on the deck come from the `ds-antilight` process
  (`/controls/*/led` writes in its journal), not from salon-deck's loop.
- Rollback documented (previous unit file `.pre-ds140`-style backup, old backend flag).

## File ownership (avoid parallel-agent conflicts)

- `repos/salon-deck-ports/salon-002-ds112-port/**` (worktree only, own branch there).
- systemd **user** units `salon-deck.service` and `ds-antilight.service`
  (`~/.config/systemd/user/` + the copies in the worktree).
- **Not owned here**: `deckstack.service` / the deckstack daemon (dedicated agent),
  anything under `repos/deckstack` except reading its contracts, other worktrees.

## Links

DS-150 (split), DS-158 (solver deletion, alpha break), DS-151/DS-159 (`ds-antilight`
helper + placement selectors), DS-149 (daemon placement), SALON-002/SALON-003,
`docs/breakdowns/salon-deck-decoupling.md`, `docs/contracts/consumers.md`.
