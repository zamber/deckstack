# Ticket DS-161 — DS-153 productionization: ds-render content schema + layer library

Date: 2026-11-29. Type: feature. Status: **Implemented** (2026-11-29, `266d68b` on main): versioned content schema + `render.json` example, WGSL layer library (ripple/gradient/vignette/scanline) with CPU fallback, reconnect + config hot-reload, `ds-render.service.example`, README ops + bench table.
Origin: DS-153 landed the prototype (`d7bfbd5`: `crates/ds-render` — wgpu shader-layer
renderer as a peer process with CPU fallback + bench). This ticket productionizes it.
**ALPHA: no backwards compatibility** for the prototype's ad-hoc config —
`render.json` gets a versioned schema; old prototype configs are rejected, not migrated.

## Scope

Finalize `crates/ds-render` as the GPU renderer intermediary process: content schema,
layer library, defaults, packaging, docs, bench.

## Task

1. **Content schema**: finalize the `render.json` (or state-tree) content schema the UI
   writes — versioned, JSON-Schema'd like the other manifests (`schemas/` style), with
   atomic temp+rename writes from producers; document it in the crate README.
2. **Layer library (WGSL)**: ripple, tint, gradient, vignette as composable shader
   layers with fixed ordering (port hubdeck-upstream `app/src-tauri/src/engine/gpu.rs`
   patterns, 519 lines; one round trip per run of layers per `docs/PERF-AUDIT-0.2.md`);
   CPU fallback path stays for headless/no-GPU.
3. **Defaults**: `render.json` defaults shipped as an example (no shipped scenes — alpha
   rule: no presets in-repo, defaults are code, examples under `examples/`).
4. **Packaging**: example systemd user unit (`ds-render.service`, modeled on the
   DS-160 units) + README (wire: peer process, reads content from state + placement
   from DS-149, pushes frames via the daemon frame plane; **no HID**).
5. **Bench rerun**: rerun the DS-153 bench on this machine (effects × CPU vs wgpu),
   compare against hubdeck's numbers (`docs/LIVING-DECK.md:476-477`: heavy ripple
   9.1 ms CPU vs 1.5 ms GPU on RTX 3060 Ti), record in the README + evidence.

## Acceptance criteria

- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace` green; schema validated by tests (reject bad render.json).
- vdev e2e (own ds-vdev from main; shared demo socket read-only): drive a content
  change through state, assert the rendered frame on the vdev target changes within
  one frame budget; layer order/ripple/tint/gradient/vignette each covered by a test.
- Bench numbers in README; example unit file present; no HID in the dep tree (guard
  test like DS-151).
- Never restart deckstack.service; no hardware access.

## File ownership (avoid parallel-agent conflicts)

- `crates/ds-render/**` only (crate, its tests, README, examples, schema file inside
  the crate; if a schema must live in `schemas/`, coordinate — root `schemas/` is
  DS-149's, prefer `crates/ds-render/schemas/`).
- **Not owned here**: root `Cargo.toml`, other crates, docs outside the crate README,
  webapp (DS-158), salon-deck worktree + units (DS-160).

## Links

DS-153 (prototype + plan `docs/breakdowns/gpu-renderer-intermediary.md`),
`repos/hubdeck-upstream/app/src-tauri/src/engine/gpu.rs`,
`repos/hubdeck-upstream/docs/LIVING-DECK.md` + `PERF-AUDIT-0.2.md` (bench numbers),
`docs/contracts/streaming.md` (frame plane), DS-149 (placement), DS-151 (peer-helper
pattern + no-HID guard), DS-160 (unit packaging model).
