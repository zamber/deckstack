# Ticket DS-168 — deckstack-watchdog.timer: re-enable policy now that storm guards exist

Date: 2026-11-29. Type: policy decision + packaging. Status: **Open**.

## Context

`deckstack-watchdog.timer` (checks every 15 s) is currently **disabled** — it was
disabled during the 2026-11-29 15:27-15:32 event storm because the watchdog *restarts
deckstack* on a sustained device disconnect (`deckstack-watchdog.service`:
`ExecStart=%h/bin/deckstack-watchdog`, "Restart deckstack after a sustained device
disconnect"), and a restart loop during a storm amplifies the storm.

Since then: DS-163 (`b2cac70`) landed daemon-side guards (change-only republish,
router event-rate shed, flap damping, `/telemetry/router`) and DS-166 (`6868212` +
`4287a5b`) landed `ds-stormguard.service` — a **report-only** watcher that emits
`deck/system/storm-detected` and never restarts anything.

## Task

1. Decide the re-enable policy: under what conditions is an automatic daemon restart
   safe and useful now? Proposal to evaluate: re-enable the timer only with a
   stormguard cross-check (no restart while `deck/system/storm-detected` is active or
   `/telemetry/router.storm_active=true` within the last N min), a longer sustained-
   disconnect threshold, and a restart rate limit (systemd `StartLimitIntervalSec`/
   `StartLimitBurst` on the unit).
2. If re-enabled: fold the drop-in rate limits (`~/.config/systemd/user/*.service.d/
   10-stormguard.conf`) into `packaging/systemd/` so they ship with the unit files.
3. If not re-enabled: document the decision + the manual runbook (journal query +
   `systemctl --user restart deckstack.service` when consumers are stopped) in
   `docs/contracts/ops` or the stormguard runbook, and close this ticket.
4. Either way: `ds-stormguard` stays report-only; any restart authority must live in
   systemd config, not in a watcher script.

## Constraints

- No hardware, no `/dev/video*`. Test with a private ds-vdev instance only.
- DS-163..166 storm rules: no per-event logging or state writes without change
  detection + min interval in anything this ticket adds.
- Do not enable/disable the timer in this ticket's implementation commit unless the
  policy decision is "re-enable with guards" — the owner flips the switch.

## Links

DS-163, DS-166, `docs/discovery/salon-001/verification-ds163.md`,
`tools/stormguard.py`, `packaging/systemd/`.
