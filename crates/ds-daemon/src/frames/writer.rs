//! The frame writer threads (DS-031): one dedicated writer thread **per module** owns the
//! send side of the transport for that module (`docs/contracts/streaming.md` §3,
//! `docs/components/frame-service.md`).
//!
//! The keys panel (`keys`) and every `key:N` are the same M4315 module — one HID handle —
//! so a single writer serializes their chunked image transfers (two writers interleaving
//! chunks on one module would tear the image, exactly what §3 forbids); the dial (M131E)
//! gets its own writer. Each writer:
//!
//! - pulls the oldest **waiting** frame of its module's targets whose slot has no in-flight
//!   frame, marks it in flight, and sends it **whole** — every chunk in order, paced by a
//!   token bucket at the device's ~2.1 MB/s ceiling (`IMAGE_WRITE_RATE_PER_S`) — never
//!   abandoning a transfer mid-sequence;
//! - holds **no lock across device I/O**: the frame is moved out of the slot under the
//!   slots lock, the lock is released, then encode + chunk + send happen lock-free; the
//!   writer shares no lock with the state task, so a slow or stuck device can never starve
//!   the control plane (structural independence, streaming.md §3);
//! - on shutdown drains what is queued (graceful stop) and exits;
//! - on a device error drops the frame (counted in `telemetry.dropped`) and publishes
//!   `deck/device/<serial>/disconnected` on the bus;
//! - **DS-154 change detection at the device edge:** before starting a send it encodes the
//!   picked frame and compares the sha256 of the encoded JPEG against the last frame
//!   ACTUALLY SENT to that target; if identical (and the heartbeat interval has not
//!   elapsed, and the cache is not cold) the device write is skipped entirely (counted in
//!   `skipped_unchanged`) while the preview/cache-visible last frame still updates. The
//!   in-flight frame is never abandoned mid-sequence — dedup only decides the NEXT frame.
//!   A heartbeat resends the last frame every [`HEARTBEAT_INTERVAL`] even if unchanged
//!   (counted in `sent_heartbeat`), and a device (re)connect marks the cache cold so the
//!   next frame is resent unconditionally once.
//!
//! The queue itself is bounded (1 in flight + 1 waiting per target, owned by
//! [`super::service`]), so the writer never blocks the IPC/stream task either: producers
//! only take the slots lock and push a wake signal.

use super::service::{QueuedFrame, ServiceInner};
use super::{chunk, encode, FrameTarget};
use crate::device::IMAGE_WRITE_RATE_PER_S;
use crate::lifecycle;
use crate::router;
use ds_device::module::module_info;
use ds_device::rate::RateLimiter;
use ds_device::vtransport::virtual_module_id;
use ds_protocol::ModuleKind;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long a writer waits on its wake channel before re-checking shutdown and the queues.
pub const WRITER_POLL: Duration = Duration::from_millis(50);

/// A whole-frame send slower than this is logged (the in-flight frame is never dropped or
/// timed out — streaming.md §3 — but a stuck device must be visible; the control plane is
/// never blocked either way because this runs on the writer's own thread).
pub const SLOW_SEND_WARN: Duration = Duration::from_secs(5);

/// DS-154: heartbeat resend interval per device target — the last sent frame is resent at
/// most every 5 s even when unchanged, in case the device lost state. Configurable via
/// [`super::service::FrameService::set_heartbeat_interval`].
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

/// DS-154: the dedup decision for picking the NEXT frame to send. Never consulted
/// mid-sequence — the in-flight frame is always sent whole (streaming.md §3, S16/M8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Send the frame to the device (new picture, or cold cache after a (re)connect).
    Send,
    /// The encoded frame is identical to the last frame actually sent and the heartbeat
    /// interval has not elapsed: skip the device write entirely (counted
    /// `skipped_unchanged`); the preview/cache-visible last frame still updates.
    Skip,
    /// Identical to the last sent frame but the heartbeat interval elapsed: resend it
    /// (counted in `sent` and `sent_heartbeat`).
    SendHeartbeat,
}

/// DS-154: pure dedup decision. `last_sent` is the (sha256, instant) of the last frame
/// ACTUALLY SENT to the target (`None` = cold cache — boot or device (re)connect, so the
/// next frame always sends once unconditionally).
pub fn decide(
    last_sent: Option<(&str, Instant)>,
    sha: &str,
    now: Instant,
    heartbeat_interval: Duration,
) -> Decision {
    match last_sent {
        None => Decision::Send,
        Some((last_sha, at)) if last_sha == sha => {
            if now.duration_since(at) >= heartbeat_interval {
                Decision::SendHeartbeat
            } else {
                Decision::Skip
            }
        }
        Some(_) => Decision::Send,
    }
}

/// Spawn the writer thread for `module`.
pub fn spawn(inner: Arc<ServiceInner>, module: ModuleKind, rx: Receiver<()>) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name(format!("ds-frames-writer-{module:?}"))
        .spawn(move || run(inner, module, rx))
        .expect("spawn frame writer thread")
}

/// The writer loop: drain every queued frame of the module (DS-154: dedup decides each
/// NEXT frame), then run one heartbeat pass, then sleep on the wake channel until
/// signaled; on shutdown, drain once more and exit (graceful stop/drain).
pub fn run(inner: Arc<ServiceInner>, module: ModuleKind, rx: Receiver<()>) {
    let limiter = RateLimiter::new(IMAGE_WRITE_RATE_PER_S);
    loop {
        while let Some((target, frame)) = take_next(&inner, module) {
            send_frame(&inner, module, target, frame, &limiter);
        }
        heartbeat_pass(&inner, module);
        if inner.shutdown.get() {
            break;
        }
        match rx.recv_timeout(WRITER_POLL) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    lifecycle::log(
        "info",
        "ds-daemon::frames::writer",
        &format!("writer for {module:?} stopped (queue drained)"),
    );
}

/// DS-154 heartbeat: for every target of this module with an empty queue and a known
/// last-SENT frame whose heartbeat interval has elapsed, re-enqueue the last sent payload
/// as the waiting frame — the normal path then resends it and counts `sent_heartbeat`.
/// Only ever enqueues when nothing is in flight or waiting, so a real producer frame is
/// never delayed or replaced by a heartbeat.
fn heartbeat_pass(inner: &ServiceInner, module: ModuleKind) {
    let interval = *inner.heartbeat_interval.lock().unwrap();
    let now = Instant::now();
    let mut slots = inner.slots.lock().unwrap();
    let mut due: Vec<(FrameTarget, Vec<u8>)> = Vec::new();
    for (target, slot) in slots.iter() {
        if target.module() != module || slot.in_flight.is_some() || slot.waiting.is_some() {
            continue;
        }
        let st = &slot.stats;
        if let (Some(_sha), Some(at), Some(payload)) =
            (&st.last_sent_sha256, st.last_sent_at, &st.last_payload)
        {
            if now.duration_since(at) >= interval {
                due.push((*target, payload.clone()));
            }
        }
    }
    for (target, payload) in due {
        let len = payload.len();
        let frame = QueuedFrame {
            seq: inner.image_seq.fetch_add(1, Ordering::SeqCst),
            payload,
            pre_encoded: true, // already the device JPEG — the writer hashes it as-is
            arrival: inner.arrival.fetch_add(1, Ordering::SeqCst),
        };
        inner.queued_bytes.fetch_add(len, Ordering::SeqCst);
        let slot = slots.get_mut(&target).expect("slot exists");
        if let Some(old) = slot.waiting.replace(frame) {
            inner
                .queued_bytes
                .fetch_sub(old.payload.len(), Ordering::SeqCst);
            slot.stats.dropped += 1;
        }
    }
    drop(slots);
}

/// Take the oldest waiting frame of this module's targets that has no in-flight frame, and
/// mark it in flight (the writer now owns it until fully sent). Returns `None` when there
/// is nothing to send right now.
pub fn take_next(inner: &ServiceInner, module: ModuleKind) -> Option<(FrameTarget, QueuedFrame)> {
    let mut slots = inner.slots.lock().unwrap();
    let mut best: Option<(FrameTarget, u64)> = None;
    for (target, slot) in slots.iter() {
        if target.module() != module {
            continue;
        }
        if slot.in_flight.is_some() || slot.waiting.is_none() {
            continue;
        }
        let arrival = slot.waiting.as_ref().expect("waiting checked").arrival;
        if best.is_none_or(|(_, a)| arrival < a) {
            best = Some((*target, arrival));
        }
    }
    let (target, _) = best?;
    let slot = slots.get_mut(&target).expect("slot exists");
    let frame = slot.waiting.take().expect("waiting checked");
    slot.in_flight = Some(super::service::InFlight {
        seq: frame.seq,
        arrival: frame.arrival,
        len: frame.payload.len(),
    });
    Some((target, frame))
}

/// Encode one picked frame to the device JPEG (pre-encoded payloads pass through).
fn encode_frame_bytes(target: FrameTarget, frame: &QueuedFrame) -> Result<Vec<u8>, SendFailure> {
    if frame.pre_encoded {
        Ok(frame.payload.clone())
    } else {
        encode::encode_frame(target, &frame.payload).map_err(|e| SendFailure {
            message: format!("{}: {e}", e.code()),
            device: false,
        })
    }
}

/// Chunk the device JPEG and send it whole, paced at the device ceiling. No lock is held
/// across any of the device I/O.
fn send_reports(
    inner: &ServiceInner,
    module: ModuleKind,
    target: FrameTarget,
    jpeg: &[u8],
    limiter: &RateLimiter,
) -> Result<(), SendFailure> {
    let transport = inner.transport.lock().unwrap().clone();
    let Some(transport) = transport.as_ref() else {
        return Err(SendFailure {
            message: "no device transport (--device none)".to_string(),
            device: false,
        });
    };
    let out_len = module_info(module).out_len;
    let reports = chunk::reports(target, jpeg, out_len);
    if reports.is_empty() {
        return Err(SendFailure {
            message: "chunker produced no reports".to_string(),
            device: false,
        });
    }
    // The transport owns module identity: send to the id of the module of this kind that
    // the transport actually has connected (a missing module is a typed error, not a panic).
    let Some(module_id) = transport.module_id(module) else {
        return Err(SendFailure {
            message: format!("module {} not connected on this transport", module.name()),
            device: false,
        });
    };
    for report in &reports {
        limiter.acquire(); // pace to the ~2.1 MB/s device ceiling, never block producers
        transport
            .send(&module_id, report)
            .map_err(|e| SendFailure {
                message: format!("image chunk send failed: {e}"),
                device: true,
            })?;
    }
    Ok(())
}

/// Why a whole-frame send failed.
struct SendFailure {
    message: String,
    /// True when the failure came from the transport (module gone) — the service then
    /// publishes `deck/device/<serial>/disconnected`.
    device: bool,
}

/// Pick one frame and run the DS-154 dedup decision BEFORE any device write: encode, hash
/// the encoded JPEG, compare against the last frame actually sent to this target. An
/// identical frame inside the heartbeat window is skipped (no device write at all); the
/// in-flight frame itself is never touched (S16/M8 — dedup only picks the NEXT frame).
fn send_frame(
    inner: &ServiceInner,
    module: ModuleKind,
    target: FrameTarget,
    frame: QueuedFrame,
    limiter: &RateLimiter,
) {
    let started = Instant::now();
    let jpeg = match encode_frame_bytes(target, &frame) {
        Ok(j) => j,
        Err(f) => {
            finish(
                inner,
                module,
                target,
                frame,
                Err(f),
                started.elapsed(),
                false,
            );
            return;
        }
    };
    let sha = sha256_hex(&jpeg);
    let decision = {
        let slots = inner.slots.lock().unwrap();
        let st = &slots.get(&target).expect("slot exists").stats;
        let last_sent = st.last_sent_sha256.as_deref().zip(st.last_sent_at);
        decide(
            last_sent,
            &sha,
            started,
            *inner.heartbeat_interval.lock().unwrap(),
        )
    };
    if decision == Decision::Skip {
        finish_skipped(inner, module, target, frame, jpeg, sha, started.elapsed());
        return;
    }
    let heartbeat = decision == Decision::SendHeartbeat;
    let result = send_reports(inner, module, target, &jpeg, limiter).map(|()| (jpeg, sha));
    let elapsed = started.elapsed();
    if elapsed > SLOW_SEND_WARN {
        lifecycle::log(
            "warn",
            "ds-daemon::frames::writer",
            &format!(
                "slow frame send for {} seq {}: {:?} (> {:?}); the control plane is unaffected",
                target.wire_name(),
                frame.seq,
                elapsed,
                SLOW_SEND_WARN
            ),
        );
    }
    finish(inner, module, target, frame, result, elapsed, heartbeat);
}

/// DS-154: an identical frame inside the heartbeat window — no device write at all. The
/// preview/cache-visible last frame still updates (same bytes, newest seq).
fn finish_skipped(
    inner: &ServiceInner,
    module: ModuleKind,
    target: FrameTarget,
    frame: QueuedFrame,
    jpeg: Vec<u8>,
    sha: String,
    elapsed: Duration,
) {
    let mut slots = inner.slots.lock().unwrap();
    let slot = slots.get_mut(&target).expect("slot exists");
    debug_assert!(
        slot.in_flight
            .as_ref()
            .is_some_and(|f| f.seq == frame.seq && f.len == frame.payload.len()),
        "in-flight marker must match the frame being finished"
    );
    slot.in_flight = None;
    inner
        .queued_bytes
        .fetch_sub(frame.payload.len(), Ordering::SeqCst);
    slot.stats.skipped_unchanged += 1;
    slot.stats.last_seq = Some(frame.seq);
    slot.stats.last_sha256 = Some(sha);
    slot.stats.last_payload = Some(jpeg);
    slot.stats.last_frame_at = Some(Instant::now());
    slot.stats.note_writer_ms(elapsed);
    // last_sent_* deliberately untouched: the device still shows the previous send, and
    // the heartbeat clock keeps running from it.
    drop(slots);
    let _ = module;
    if let Some(bus) = inner.stream_bus.lock().unwrap().as_ref() {
        bus.grant_credits(&target.wire_name(), 1);
    }
}

/// Record the outcome of one frame: sent (whole) or dropped (counted), release the budget
/// bytes and the in-flight marker, re-grant one stream credit, and publish the disconnect
/// event when the module went away. On a successful send the DS-154 last-SENT baseline
/// (sha256 + instant) is updated; `heartbeat` marks interval-driven resends. `result`
/// carries the encoded JPEG + its sha on success.
fn finish(
    inner: &ServiceInner,
    module: ModuleKind,
    target: FrameTarget,
    frame: QueuedFrame,
    result: Result<(Vec<u8>, String), SendFailure>,
    elapsed: Duration,
    heartbeat: bool,
) {
    let mut slots = inner.slots.lock().unwrap();
    let slot = slots.get_mut(&target).expect("slot exists");
    debug_assert!(
        slot.in_flight
            .as_ref()
            .is_some_and(|f| f.seq == frame.seq && f.len == frame.payload.len()),
        "in-flight marker must match the frame being finished"
    );
    slot.in_flight = None;
    inner
        .queued_bytes
        .fetch_sub(frame.payload.len(), Ordering::SeqCst);
    match result {
        Ok((jpeg, sha)) => {
            slot.stats.sent += 1;
            if heartbeat {
                slot.stats.sent_heartbeat += 1;
            }
            slot.stats.bytes += jpeg.len() as u64;
            slot.stats.last_seq = Some(frame.seq);
            slot.stats.last_sha256 = Some(sha.clone());
            slot.stats.last_payload = Some(jpeg);
            slot.stats.last_frame_at = Some(Instant::now());
            // DS-154: the device now shows this frame — the dedup baseline moves
            slot.stats.last_sent_sha256 = Some(sha);
            slot.stats.last_sent_at = Some(Instant::now());
            slot.stats.window_sent += 1;
            slot.stats.note_writer_ms(elapsed);
        }
        Err(f) => {
            slot.stats.dropped += 1;
            slot.stats.last_seq = Some(frame.seq);
            lifecycle::log(
                "error",
                "ds-daemon::frames::writer",
                &format!(
                    "frame seq {} for target {} dropped: {}",
                    frame.seq,
                    target.wire_name(),
                    f.message
                ),
            );
            if f.device {
                let serial = inner
                    .transport
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|t| t.module_id(module))
                    .map(|m| m.serial)
                    .unwrap_or_else(|| virtual_module_id(module).serial);
                inner.bus.publish(router::device_event(
                    &serial,
                    "disconnected",
                    serde_json::json!({"target": target.wire_name(), "seq": frame.seq}),
                ));
            }
        }
    }
    drop(slots);
    // the queue drained one frame: re-grant one credit to the producers of this target
    if let Some(bus) = inner.stream_bus.lock().unwrap().as_ref() {
        bus.grant_credits(&target.wire_name(), 1);
    }
}

/// sha256 of the sent device JPEG, lowercase hex (the `last_sha256` telemetry field).
fn sha256_hex(data: &[u8]) -> String {
    ds_device::chunks::sha256_of(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_send_constant_matches_the_contract_failure_mode() {
        assert_eq!(SLOW_SEND_WARN, Duration::from_secs(5));
        assert_eq!(WRITER_POLL, Duration::from_millis(50));
        assert_eq!(HEARTBEAT_INTERVAL, Duration::from_secs(5));
    }

    #[test]
    fn ds154_decide_truth_table() {
        let now = Instant::now();
        let hb = Duration::from_secs(5);
        // cold cache (boot / device (re)connect): always send once, unconditionally
        assert_eq!(decide(None, "aa", now, hb), Decision::Send);
        // identical to the last SENT frame, inside the heartbeat window -> skip
        let sent_at = now - Duration::from_secs(2);
        assert_eq!(decide(Some(("aa", sent_at)), "aa", now, hb), Decision::Skip);
        // identical but the heartbeat interval elapsed -> heartbeat resend
        let sent_long_ago = now - Duration::from_secs(6);
        assert_eq!(
            decide(Some(("aa", sent_long_ago)), "aa", now, hb),
            Decision::SendHeartbeat
        );
        // exactly at the boundary -> heartbeat
        let at_edge = now - hb;
        assert_eq!(
            decide(Some(("aa", at_edge)), "aa", now, hb),
            Decision::SendHeartbeat
        );
        // a different picture -> send, regardless of timing
        assert_eq!(decide(Some(("aa", sent_at)), "bb", now, hb), Decision::Send);
        assert_eq!(
            decide(Some(("aa", sent_long_ago)), "bb", now, hb),
            Decision::Send
        );
    }
}
