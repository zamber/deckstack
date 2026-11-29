# Ticket DS-154 — change-detected, on-demand frame push to the device

Date: 2026-11-29. Type: feature (perf). Status: **Implemented** (2026-11-29, `506041d` on main): sha256 change detection at the device-write step (skip unchanged, never mid-send), 5 s heartbeat resend, cold-cache resend on reconnect, `/telemetry/frames/<target>/{sent,skipped_unchanged,sent_heartbeat,dropped}`.
Owner requirement 2026-11-29: today the writer sends every queued frame to the module at
up to the device rate even when the picture is identical — full-FPS chatter on the
client→device link (~2.1 MB/s cap, `upstream/PROTOCOL.md:265`).

## Spec

- The daemon compares each frame (**after encode**, by sha256 of the encoded JPEG bytes —
  `ds_vdev::sha256_hex` exists) against the last frame **actually sent** to that module
  target; if identical, skip the device write entirely (count in `/telemetry` as
  `frames.skipped_unchanged` per target), while still updating the preview/cache-visible
  last frame.
- Invariants that must NOT break (`docs/contracts/streaming.md` §3, S16/M8): never
  abandon an **in-flight** transfer mid-sequence; dedup only applies when picking the
  **next** frame to send. On device (re)connect the writer must resend the last frame
  unconditionally once (device cache is cold).
- Heartbeat: resend the last frame to a device target at most every N seconds (default
  5 s, configurable) even if unchanged, in case the device lost state; count these as
  `frames.sent_heartbeat`.
- Animated/GIF frames: dedup applies per produced frame naturally (each differs); no
  special casing beyond hashing encoded output.
- Internal planes stay full speed: producers (stream socket, state image paths) and
  `/preview` consumers are unaffected — dedup happens only at the device-write step in
  the writer/service.
- Expose counters in `/telemetry/frames/*` per target: `sent`, `skipped_unchanged`,
  `sent_heartbeat`, `dropped`.

## Task

1. `crates/ds-daemon/src/frames/**`: add per-target "last sent sha256" state in the
   writer/service; hash the encoded JPEG at the pick-next-frame step; skip the device
   write when unchanged (still update the preview-visible last frame); heartbeat timer
   per target (default 5 s, configurable via state `/settings` or CLI arg — follow the
   existing settings pattern); unconditional resend on (re)connect (`set_transport`).
2. Counters into `/telemetry/frames/<target>/{sent,skipped_unchanged,sent_heartbeat,dropped}`
   following the existing `/telemetry/*` sampling rules (`docs/contracts/state.md` §0:
   ≤ 1 Hz, non-durable, never persisted).
3. Docs: `docs/contracts/streaming.md` §3 (queue policy) gains the dedup/heartbeat
   paragraph with the S16/M8 invariant called out explicitly; `docs/components/frame-service.md`
   updated (writer state machine: waiting → in-flight → sent; last-sent-hash per target).

## Acceptance criteria

- Unit/integration tests in `crates/ds-daemon` (mock transport like `device.rs` tests):
  identical consecutive frames → exactly one device write; changed frame → write;
  in-flight frame is never skipped mid-sequence; reconnect → unconditional resend;
  heartbeat fires at the configured N s when idle; counters increment correctly.
- vdev end-to-end (own `ds-vdev` instance or the shared demo socket **read-only**;
  never restart the live daemon): push the same image twice → second push produces
  `skipped_unchanged` and no device bytes (observable via vdev frame counters/journal);
  `replug` → one unconditional resend (`sent`); idle 6 s → one `sent_heartbeat`.
- `cargo fmt --check`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`
  green; `docs/contracts/streaming.md` + `docs/components/frame-service.md` updated.
- Live impact note: with dedup, an idle deck produces ~1 write / 5 s / target instead of
  up to 24 fps — measure before/after on the vdev and record in the evidence doc.

## File ownership (avoid parallel-agent conflicts)

- `crates/ds-daemon/src/frames/**`, `docs/contracts/streaming.md`,
  `docs/components/frame-service.md`, and `/telemetry` schema notes in
  `docs/contracts/state.md` §0 only if a new tree is needed.
- **Not owned here**: `crates/ds-device/**`, `crates/ds-vdev/**` (except read-only use),
  `clients/preview-web/**` (DS-156), `tools/**`, preview contract.

## Links

`docs/contracts/streaming.md` §3 (S16/M8), `docs/10-architecture.md` §2 (frame plane),
DS-126/DS-129 (frame stream verified, latest-frame-wins), DS-112 (re-push cache on
reconnect), `upstream/PROTOCOL.md:244,265` (device rate caps).
