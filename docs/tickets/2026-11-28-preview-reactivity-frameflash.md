# Ticket DS-131 — preview webapp: input/rebind reactivity lag + frame flash on load

Date: 2026-11-28. Type: client perf/bugfix in clients/preview-web/.
**Status: implemented** (2026-11-28, a35c148): rAF-batched rendering + input-signature
skips + decode-then-swap frame apply; p95 event→paint 13.7–16.2 ms (target < 50 ms),
0 blank samples / 0 href clears — `docs/discovery/salon-001/verification-ds131-ds132.md` §2.

## Symptoms (owner, live deck)

- The deck map feels laggy to react to changes (reconnect/orientation/value events).
- Screen FPS improved (DS-126) but frames still FLASH briefly when a frame is loaded —
  root cause unknown; track it down (candidates: the <image> is re-created per render
  and briefly empty before applyCachedFrames runs; the frame op's fallback re-encode
  from /controls state serving a stale/blank frame; href replaced mid-paint).

## Requirements

1. Measure event->paint latency in the page (performance.now around ws event -> DOM
   mutation) and remove avoidable work from the render path (renderDeck rebuilds all
   module DOM every event; consider keyed reuse or at least deferring to rAF once).
2. Eliminate the frame flash: the <image> must keep its old href until the new frame
   is decoded/applied; never clear href; apply cached frames synchronously within the
   same render pass; verify with a 50 ms DOM sampler that href is never empty after first set.
3. Playwright evidence on vdev (:39955) + live deck: latency numbers, 0-flash samples,
   screenshots under docs/discovery/salon-001/ (prefix ds131-).

## Links
DS-124, DS-126, DS-129, SALON-003.
