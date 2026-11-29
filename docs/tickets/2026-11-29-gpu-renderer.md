# Ticket DS-153 — GPU renderer as an intermediary process (research + plan)

Date: 2026-11-29. Type: research + plan (no implementation in this ticket). Status:
**Superseded** — the prototype landed (`d7bfbd5`, `crates/ds-render`: wgpu shader-layer
renderer as a peer process, CPU fallback, bench); productionization (content schema,
layer library, render.json defaults, unit, README, bench rerun) is ticketed as
**DS-161**.
Origin: `docs/reviews/2026-11-29-deckstack-vs-hubdeck-architecture.md` §4 (gap 5):
heavy pixel work must not run in the consumer's loop (salon-deck Python today). hubdeck's
Rust fork renders deck-wide effects on the GPU via wgpu shader layers
(`repos/hubdeck-upstream/app/src-tauri/src/engine/gpu.rs`, 519 lines) — measured in its
`docs/LIVING-DECK.md:476-477`: a heavy ripple (full-size field, 48 steps, caustics)
**CPU 9.1 ms vs GPU 1.5 ms** per frame, pictures equal within 1 of 255; GPU start-up
0.7–1 s, pipeline creation 3–70 ms.

## Scope

Research + a written plan only. Deliverable is a design doc, not code. Question to
answer: should keys/dial screen rendering move into a **separate Rust renderer process**
that owns the canvas (python UI only sends content — icons/labels — as state), or into
the daemon's frame plane, or stay in the UI app?

## Task

1. Read the references: `repos/hubdeck-upstream/app/src-tauri/src/engine/gpu.rs` (wgpu
   WGSL shader layers, layer ordering, one round trip per run of layers per
   `docs/PERF-AUDIT-0.2.md`), `engine/canvas.rs` (CPU reference), `docs/LIVING-DECK.md`
   §bench numbers (CPU 2.2–15.6 ms/frame depending on effect vs GPU; ripple 9.1 vs 1.5 ms
   on RTX 3060 Ti), and deckstack's frame plane (`docs/contracts/streaming.md`,
   `crates/ds-daemon/src/frames/`) — the daemon already owns device-side JPEG chunking
   at ~24 fps displayed, ~2.1 MB/s device cap.
2. Write **`docs/breakdowns/gpu-renderer-intermediary.md`**: options compared —
   (a) renderer as a separate Rust process owning the canvas for keys/dial screens,
   consuming content from state + placement (DS-149) and pushing frames through the
   daemon frame plane; (b) renderer inside ds-daemon's frame plane; (c) status quo
   (consumer-local rendering) — with pros/cons, process/wire diagram, frame format and
   rate budget against the 2.1 MB/s device cap, wgpu-vs-CPU bench plan on this machine,
   HID-ownership rule (renderer is a peer: no hidraw, only daemon socket/frame plane),
   migration path from salon-deck (DS-150/DS-151 relationship), and a recommendation.
3. Include a small bench plan (effects × CPU vs wgpu, measured on this box) to run when
   implementation is ticketed, citing hubdeck's numbers as the prior.

## Acceptance criteria

- `docs/breakdowns/gpu-renderer-intermediary.md` committed; covers all three options,
  the wire/format, the rate budget vs the device cap, the no-HID rule, the DS-149/150/151
  dependencies, and ends with an explicit recommendation + the follow-up ticket text.
- Cites `gpu.rs`, `LIVING-DECK.md` (incl. the 9.1 vs 1.5 ms ripple numbers),
  `PERF-AUDIT-0.2.md`, `docs/contracts/streaming.md`.
- Docs-only: `git diff --stat` shows only the new file; no crate, schema, or contract
  changes.

## File ownership (avoid parallel-agent conflicts)

- `docs/breakdowns/gpu-renderer-intermediary.md` (new) only.
- **Not owned here**: any crate (`crates/**`), root `Cargo.toml` (DS-151 owns it this
  round), `docs/contracts/**` (DS-149/DS-152), salon-deck worktree (DS-150).

## Links

Review §4 gap 5; `repos/hubdeck-upstream/app/src-tauri/src/engine/gpu.rs`;
`repos/hubdeck-upstream/docs/LIVING-DECK.md` (bench numbers), `docs/PERF-AUDIT-0.2.md`;
`docs/contracts/streaming.md`; `docs/10-architecture.md` §2 (frame plane);
DS-149 (placement), DS-150 (salon-deck split), DS-151 (Rust ambilight helper).
