# Ticket index — docs/tickets/

One line per ticket: number, file, status. Statuses are updated by hygiene sweeps;
the ticket file itself is authoritative for scope/evidence.

## SALON sessions (salon/)

| Ticket | File | Status |
|---|---|---|
| SALON-001 | `salon/SALON-001.md` | done (2026-11-27, evidence `docs/discovery/salon-001/`) |
| SALON-002 | `salon/SALON-002.md` | deployed + live verified (DS-140, 2026-11-28) |
| SALON-003 | `salon/SALON-003-verify-preview-deck-map-on-hardware-with-camera.md` | partially verified (DS-125 live PASS 2026-11-28; rest via DS-137/DS-162/DS-167) |

## DS tickets (chronological)

| Ticket | File | Status |
|---|---|---|
| DS-112 | `2026-11-25-module-position-orientation.md` | implemented (vibe/integration-ds-112-115) |
| DS-113 | `2026-11-25-action-metadata-virtual-deck.md` | implemented (vibe/integration-ds-112-115) |
| DS-114 | `2026-11-25-focus-payload-pid-optional.md` | implemented (vibe/integration-ds-112-115) |
| DS-115 | `2026-11-26-focus-sender-blocking-shutdown.md` | fixed (watchdog thread) |
| DS-116 | `2026-11-27-landlock-abi-probe-close-o6-o11.md` | implemented (0b51ad4; O6/O11 closed, ABI 11) |
| DS-117 | `2026-11-27-cli-contract-later-phase-verbs.md` | implemented (6ea5bf1) |
| DS-118 | `2026-11-27-vdev-target-vocabulary-panel-alias.md` | implemented (0865bbc) |
| DS-119 | `2026-11-27-settings-schema-free-form.md` | implemented (b1360f2) |
| DS-120 | `2026-11-27-daemon-restart-on-module-hotplug.md` | fixed (merged on main) |
| DS-121 | `2026-11-28-preview-webapp.md` | implemented (501e078 + cec1351/826670c) |
| DS-122 | `2026-11-28-placement-matrix-salon.md` | implemented (d547e67, camera-verified corrections) |
| DS-123 | `2026-11-28-placement-solver.md` | implemented |
| DS-124 | `2026-11-28-preview-webapp-solver.md` | implemented (c876bc6) |
| DS-125 | `2026-11-28-camera-verify-preview.md` | verified (2026-11-28, SALON-003) |
| DS-126 | `2026-11-28-preview-streaming-perf-reconnect.md` | implemented (aca5e45) |
| DS-127 | `2026-11-28-preview-webapp-styling.md` | implemented (aca5e45; round 2 = DS-132 a35c148) |
| DS-128 | `2026-11-28-salon-deck-reattach-foolproof.md` | implemented (salon-deck `salon-002-ds112-port`) |
| DS-129 | `2026-11-28-preview-e2e-vdev-reattach.md` | implemented + verified (63ee9f6, 504168d) |
| DS-130 | `2026-11-28-rescan-slot-change-reseat.md` | fixed (device_task.rs) |
| DS-131 | `2026-11-28-preview-reactivity-frameflash.md` | implemented (a35c148) |
| DS-132 | `2026-11-28-preview-styling-round2.md` | implemented (a35c148) |
| DS-133 | `2026-11-28-position-reconnect-api-docs.md` | implemented (0fa8d50) |
| DS-134 | `2026-11-28-reconnect-registration-bug.md` | fixed (d6b1821) |
| DS-135 | `2026-11-28-ci-pipelines-failing.md` | implemented (7495020) |
| DS-136 | `2026-11-28-docs-proofread.md` | done |
| DS-137 | `2026-11-28-vertical-orientation-render.md` | implemented, camera-verified (evidence ds137-*) |
| DS-138 | `2026-11-28-matrix-coverage-slot-arithmetic.md` | implemented (135 matrix entries; evidence ds138-*) |
| DS-139 | `2026-11-28-reseat-popin-live.md` | verified PASS, no fix needed (708b643) |
| DS-140 | `2026-11-28-salon-deck-deploy-live.md` | implemented + live verified (df25a96) |
| DS-141 | `2026-11-28-frame-fps-measurement.md` | implemented (d82098a; verification-ds141.md) |
| DS-142 | `2026-11-28-vertical-camera-oracle.md` | verified via DS-137/DS-162 camera evidence; residual per-kind checks in DS-167 |
| DS-143 | `2026-11-28-rotation-anchor-180.md` | implemented (2b8a5b6; ds143-* camera evidence) |
| DS-144 | `2026-11-28-backlight-streaming-preview.md` | implemented (768a27d; ds144-*) |
| DS-145 | `2026-11-29-ambilight-fps-release-build.md` | implemented (release deploy; proxy docs note still open) |
| DS-146 | `2026-11-29-rotation-reporting-consumer.md` | implemented (6dfde16; salon-deck DS-146 199982a) |
| DS-147 | `2026-11-29-rim-segmented-rgb.md` | closed with evidence (c91a288): rim is one RGB zone |
| DS-148 | `2026-11-29-preview-layout-loader.md` | implemented (208006e) |
| DS-149 | `2026-11-29-placement-daemon-owned.md` | implemented (ae507fd; change-detected in DS-163 b2cac70) |
| DS-150 | `2026-11-29-salon-deck-decoupling.md` | superseded — landed via DS-160 (salon-deck 9895861/728500d) |
| DS-151 | `2026-11-29-rust-ambilight.md` | implemented (67487d6) |
| DS-152 | `2026-11-29-consumer-docs.md` | implemented (063506a) |
| DS-153 | `2026-11-29-gpu-renderer.md` | superseded by DS-161 (prototype d7bfbd5) |
| DS-154 | `2026-11-29-frame-push-dedup.md` | implemented (506041d) |
| DS-155 | `2026-11-29-clippy-all-targets.md` | implemented (4ec89b1) |
| DS-156 | `2026-11-29-webapp-placement-consumer.md` | superseded — landed as DS-156 (16699be) |
| DS-157 | — (redeploy verification) | done (730363c docs) |
| DS-158 | `2026-11-29-delete-consumer-solvers.md` | implemented (3293514; conformance d0f96bc) |
| DS-159 | `2026-11-29-ambilight-placement-selectors.md` | implemented (a8b68cf) |
| DS-160 | `2026-11-29-salon-deck-final-split-deploy.md` | implemented (salon-deck 728500d + deckstack 3293514/a8b68cf/0e76a8c) |
| DS-161 | `2026-11-29-ds-render-productionization.md` | implemented (266d68b) |
| DS-162 | `2026-11-29-dial-screen-rotation.md` | resolved, camera-verified (salon-deck 55a13d6 + 4aef8b9) |
| DS-163 | `2026-11-29-daemon-event-storm-guards.md` | implemented + live deployed (b2cac70; verification-ds163.md) |
| DS-164 | `2026-11-29-salon-config-write-debounce.md` | implemented (salon-deck 899c084) |
| DS-165 | `2026-11-29-antilight-storm-proofing.md` | implemented (0e76a8c) |
| DS-166 | `2026-11-29-stormguard-watcher.md` | implemented (6868212 + 4287a5b; unit live) |
| DS-167 | `2026-11-29-ds167-screen-rotation-offsets.md` | in progress (35c5722) |
| DS-168 | `2026-11-29-watchdog-reenable-policy.md` | open — deckstack-watchdog.timer re-enable policy now that stormguard (DS-166) + DS-163 guards exist |
| DS-169 | `2026-11-29-salon-m6-ds-render-pixels.md` | open — salon-deck M6: adopt ds-render for panel/dial pixels |
| DS-170 | `2026-11-29-green-dial-default.md` | open — green dial LED default from ambilight (owner note; not covered by DS-159 selectors) |

Non-DS ticket: `salon-deck-ticketing.md` — proposed (salon-deck ticketing convention).
