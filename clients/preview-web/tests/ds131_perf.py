#!/usr/bin/env python3
"""ds131_perf.py — DS-131 perf + frame-flash harness for the preview webapp.

Drives the real webapp (clients/preview-web, served at http://127.0.0.1:8080/)
in headless chromium and measures, per ticket DS-131:

  (a) ws-event -> DOM-paint latency: an init script wraps WebSocket (timestamps
      every `op:"event"` message), observes DOM mutations on #deck / #controls /
      #inspector-body (MutationObserver, incl. href attribute changes) and runs a
      rAF ticker (frame times). Per event, latency = (frame that paints the first
      post-event mutation) - event time; the DOM-mutation latency is kept too.
      p50/p95/max are reported over all events that caused a mutation.
  (b) frame FLASH: a 50 ms DOM sampler records every `image.frameshot` href; a
      sample counts as BLANK when a kind's href is empty after having been set
      once (per kind). The MutationObserver also records any href removal/empty
      write. Acceptance: 0 blank samples, 0 href clears, on vdev AND live.

Targets:
  * vdev (port 39955, token from DS-129): scripted `ds-vdevctl inject` control
    events (faders/dial/knobs -> /controls events, the renderSoon path) and
    `move` reseats (/devices events, the immediate path), plus a ~20 s
    streaming window with concurrent injections/moves while the 50 ms sampler
    runs. Reference slots are restored in a finally block.
  * live: READ-ONLY pass — the URL comes from `ds-preview-link` (dynamic port);
    no writes, no hardware touch. Passive ~45 s sampling: whatever events the
    deck emits on its own (the owner may be reconfiguring it) plus the frame
    stream are measured; 0-blank is checked the same way.

Screenshots: `<shots>/ds131-<tag>-vdev-full.png`, `ds131-<tag>-vdev-<kind>.png`
(module close-ups), `ds131-<tag>-live-full.png`. JSON dump via --out.

How to run (repo root; vdev demo + `serve.py` on 8080 running):

    python3 clients/preview-web/tests/ds131_perf.py --tag before
    python3 clients/preview-web/tests/ds131_perf.py --tag after  --vdev-only
    python3 clients/preview-web/tests/ds131_perf.py --tag after  --live-only

Env overrides: DS131_VDEV_SOCK/PORT/TOKEN, DS131_WEBAPP, DS131_SHOTS,
DS131_OUT, DS131_LIVE_URL (default: output of `ds-preview-link`).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
import urllib.parse

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))
VDEV_SOCK = os.environ.get("DS131_VDEV_SOCK", "/tmp/ds121-demo/vdev.sock")
VDEVCTL = os.path.join(REPO, "target", "debug", "ds-vdevctl")
VDEV_PORT = int(os.environ.get("DS131_VDEV_PORT", "39955"))
VDEV_TOKEN = os.environ.get(
    "DS131_VDEV_TOKEN",
    "dace73774761fe86d712982550059c118bdf01ba109978ba94fde760695a7fa6",
)
WEBAPP = os.environ.get("DS131_WEBAPP", "http://127.0.0.1:8080/")
SHOTS = os.environ.get("DS131_SHOTS", os.path.join(REPO, "docs", "discovery", "salon-001"))
OUT = os.environ.get("DS131_OUT", "")
LIVE_URL = os.environ.get("DS131_LIVE_URL", "")

REF_SLOTS = {
    "base": "1-4-4", "keys": "2-3", "faders": "1-1-3",
    "knobs": "1-2-3", "rollers": "3-3", "dial": "1-3-4",
}

# vdev scripted phase: (delay_s, kind, payload) — control events first (the
# renderSoon path), then reseats (the /devices immediate path).
SCRIPT = [
    (0.0, "inject", '{"module":"faders","faders":[10,20,30,40,50],"at_ms":0}'),
    (0.4, "inject", '{"module":"faders","faders":[90,80,70,60,100],"at_ms":400}'),
    (0.4, "inject", '{"module":"dial","dial_delta":3,"at_ms":800}'),
    (0.4, "inject", '{"module":"knobs","knob":1,"knob_delta":2,"at_ms":1200}'),
    (0.4, "inject", '{"module":"rollers","roller":0,"roller_delta":-2,"at_ms":1600}'),
    (0.4, "inject", '{"module":"faders","faders":[50,50,50,50,50],"at_ms":2000}'),
    (0.8, "move", "faders 1-2-1"),
    (0.8, "move", "dial 1-1-3"),
    (0.8, "move", "keys 2-2"),
    (0.8, "move", "keys 2-3"),
    (0.8, "move", "dial 1-3-4"),
    (0.8, "move", "faders 1-1-3"),
]
# during the streaming window: interleaved injections + one reseat pair
STREAM_SCRIPT = [
    (2.0, "inject", '{"module":"faders","faders":[5,95,35,65,15],"at_ms":0}'),
    (4.0, "inject", '{"module":"dial","dial_delta":-4,"at_ms":2000}'),
    (6.0, "move", "rollers 1-1-4"),
    (8.0, "inject", '{"module":"knobs","knob":0,"knob_delta":-3,"at_ms":6000}'),
    (10.0, "inject", '{"module":"faders","faders":[100,0,100,0,100],"at_ms":8000}'),
    (12.0, "move", "rollers 3-3"),
    (14.0, "inject", '{"module":"dial","dial_delta":7,"at_ms":12000}'),
    (16.0, "inject", '{"module":"faders","faders":[50,50,50,50,50],"at_ms":14000}'),
]
STREAM_SECONDS = 20
LIVE_SECONDS = int(os.environ.get("DS131_LIVE_SECONDS", "45"))

INIT_SCRIPT = r"""
window.__evLog = [];    // {t, path, rev} per ws event message
window.__mutLog = [];   // {t, target, attr} per DOM mutation (childList / href)
window.__frames = [];   // rAF ticker timestamps (ring)
window.__frameLog = []; // {t, target, sha, hasData, len} per preview.frame
window.__evAt = null;   // last ws event time (for app-side probes)
window.__latLog = [];   // app.js DS-131 probe: {evs:[t...], dom, paint} per render
window.__everSet = {};  // kind -> true once any of its images had an href
window.__blanks = [];   // {t, kind} 50 ms sampler: href empty after first set
window.__hrefClear = [];// {t, kind} MutationObserver: href removed/emptied
window.__samples = [];  // {t, kinds: {kind: len}} every 50 ms (ring)
window.__minLen = {};   // kind -> smallest non-empty href length seen
(function () {
  const Orig = window.WebSocket;
  function Wrapped(url, proto) {
    const ws = proto ? new Orig(url, proto) : new Orig(url);
    ws.addEventListener('message', (m) => {
      try {
        const msg = JSON.parse(m.data);
        if (msg.op === 'event') {
          window.__evLog.push({ t: performance.now(), path: msg.path || '', rev: msg.rev });
          window.__evAt = performance.now();
        }
        if (msg.op === 'preview.frame') {
          window.__frameLog.push({ t: performance.now(), target: msg.target,
            sha: msg.sha256 || null, hasData: !!msg.data, len: msg.data ? msg.data.length : 0 });
        }
      } catch (e) {}
    });
    return ws;
  }
  Wrapped.prototype = Orig.prototype;
  window.WebSocket = Wrapped;
})();
(function () {
  const obs = new MutationObserver((recs) => {
    const t = performance.now();
    for (const r of recs) {
      if (r.type === 'childList') {
        window.__mutLog.push({ t: t, target: (r.target.id || r.target.tagName || '?'), attr: null });
      } else if (r.type === 'attributes' && r.attributeName === 'href') {
        const nv = r.target.getAttribute('href');
        const g = r.target.closest('g.module');
        const kind = g ? (g.getAttribute('class').match(/m-(\w+)/) || [null, '?'])[1] : '?';
        window.__mutLog.push({ t: t, target: 'href', attr: kind });
        if (!nv || nv.length === 0) { window.__hrefClear.push({ t: t, kind: kind }); }
      }
    }
    if (window.__mutLog.length > 20000) { window.__mutLog.splice(0, 10000); }
  });
  function attach() {
    ['deck', 'controls'].forEach((id) => {
      const el = document.getElementById(id);
      if (el) { obs.observe(el, { childList: true, subtree: true, attributes: true, attributeFilter: ['href'] }); }
    });
    const ins = document.getElementById('inspector-body');
    if (ins) { obs.observe(ins, { childList: true, subtree: true }); }
  }
  if (document.getElementById('deck')) { attach(); }
  else { document.addEventListener('DOMContentLoaded', attach); }
})();
(function tick() {
  window.__frames.push(performance.now());
  if (window.__frames.length > 20000) { window.__frames.splice(0, 10000); }
  requestAnimationFrame(tick);
})();
(function sample() {
  const t = performance.now();
  const kinds = {};
  document.querySelectorAll('image.frameshot').forEach((im) => {
    const g = im.closest('g.module');
    const kind = g ? (g.getAttribute('class').match(/m-(\w+)/) || [null, '?'])[1] : '?';
    const h = im.getAttribute('href') || '';
    if (h.length > 0) {
      window.__everSet[kind] = true;
      if (!(kind in window.__minLen) || h.length < window.__minLen[kind]) { window.__minLen[kind] = h.length; }
      kinds[kind] = Math.max(kinds[kind] || 0, h.length);
    } else {
      kinds[kind] = 0;
      if (window.__everSet[kind]) { window.__blanks.push({ t: t, kind: kind }); }
    }
  });
  window.__samples.push({ t: t, kinds: kinds });
  if (window.__samples.length > 4000) { window.__samples.splice(0, 2000); }
  setTimeout(sample, 50);
})();
"""

COLLECT_JS = r"""
() => ({
  conn: document.getElementById('conn').textContent,
  revText: document.getElementById('rev').textContent,
  renderCount: window.__renderCount || 0,
  helloAt: window.__helloAt || null,
  frameFirstAt: window.__frameFirstAt || null,
  evLog: window.__evLog, mutLog: window.__mutLog, frames: window.__frames, latLog: window.__latLog,
  frameLog: window.__frameLog, everSet: window.__everSet, blanks: window.__blanks,
  hrefClear: window.__hrefClear, samples: window.__samples, minLen: window.__minLen,
  nmods: document.querySelectorAll('#deck g.module').length,
  nframeshots: document.querySelectorAll('#deck image.frameshot').length,
  imgs: Array.from(document.querySelectorAll('#deck image.frameshot')).map((im) => {
    const g = im.closest('g.module');
    return { kind: g ? (g.getAttribute('class').match(/m-(\w+)/) || [null, '?'])[1] : '?',
             len: (im.getAttribute('href') || '').length };
  })
})
"""


def vdevctl(*args: str) -> str:
    p = subprocess.run([VDEVCTL, "--socket", VDEV_SOCK, *args],
                       capture_output=True, text=True, timeout=30)
    return (p.stdout + p.stderr).strip()


def inject(event_json: str) -> str:
    """`ds-vdevctl inject` takes an ndjson FILE (not a JSON arg) — one event per call."""
    import tempfile
    with tempfile.NamedTemporaryFile("w", suffix=".ndjson", delete=False) as f:
        f.write(event_json + "\n")
        path = f.name
    try:
        return vdevctl("inject", path)
    finally:
        os.unlink(path)


def vdev_slots() -> dict:
    out = vdevctl("slots")
    slots = {}
    for line in out.splitlines():
        m = re.match(r"(\w+)\s+pid=\S+\s+slot=(\S+)", line)
        if m:
            slots[m.group(1)] = m.group(2)
    return slots


def live_url() -> str:
    if LIVE_URL:
        return LIVE_URL
    p = subprocess.run(["ds-preview-link"], capture_output=True, text=True, timeout=15)
    url = (p.stdout + p.stderr).strip().splitlines()[-1].strip()
    if not url.startswith("http"):
        raise SystemExit("ds-preview-link did not print a URL: " + url)
    return url


def percentiles(xs, ps=(50, 95, 99)):
    if not xs:
        return {f"p{p}": None for p in ps} | {"max": None, "n": 0}
    xs = sorted(xs)
    out = {"n": len(xs)}
    for p in ps:
        k = min(len(xs) - 1, int(round((p / 100.0) * (len(xs) - 1))))
        out[f"p{p}"] = round(xs[k], 2)
    out["max"] = round(xs[-1], 2)
    out["mean"] = round(sum(xs) / len(xs), 2)
    return out


def observer_lats(collected):
    """Cross-check / fallback: pair each ws event with the first following DOM
    mutation; paint = first rAF frame at/after that mutation (upper bound)."""
    ev, mut, frames = collected["evLog"], collected["mutLog"], collected["frames"]
    dom_lats, paint_lats = [], []
    mi = 0
    for e in ev:
        while mi < len(mut) and mut[mi]["t"] < e["t"]:
            mi += 1
        if mi < len(mut) and mut[mi]["t"] - e["t"] < 1000:
            m = mut[mi]
            dom_lats.append(m["t"] - e["t"])
            lo, hi = 0, len(frames) - 1
            fi = len(frames)
            while lo <= hi:
                mid = (lo + hi) // 2
                if frames[mid] >= m["t"]:
                    fi = mid
                    hi = mid - 1
                else:
                    lo = mid + 1
            if fi < len(frames):
                paint_lats.append(frames[fi] - e["t"])
    return dom_lats, paint_lats


def analyze(collected: dict) -> dict:
    lat = collected.get("latLog") or []
    dom_lats, paint_lats = [], []
    for entry in lat:
        for t in entry.get("evs", []):
            dom_lats.append(entry["dom"] - t)
            if entry.get("paint"):
                paint_lats.append(entry["paint"] - t)
    obs_dom, _obs_paint = observer_lats(collected)
    if not dom_lats:
        # old app.js without the in-page probe: observer estimate only
        dom_lats, paint_lats = obs_dom, observer_lats(collected)[1]
    return finish(collected, dom_lats, paint_lats, obs_dom, lat)


def finish(collected, dom_lats, paint_lats, obs_dom, lat):
    mut, ev, frames = collected["mutLog"], collected["evLog"], collected["frames"]
    # frame arrival -> href mutation (frame applied) latency
    frame_apply = []
    fi = 0
    for f in collected["frameLog"]:
        if not f["hasData"]:
            continue
        while fi < len(mut) and mut[fi]["t"] < f["t"]:
            fi += 1
        if fi < len(mut) and mut[fi]["t"] - f["t"] < 1000 and mut[fi]["attr"]:
            frame_apply.append(mut[fi]["t"] - f["t"])
    ev_detail = []
    mi = 0
    for e in ev:
        while mi < len(mut) and mut[mi]["t"] < e["t"]:
            mi += 1
        if mi < len(mut) and mut[mi]["t"] - e["t"] < 1000:
            ev_detail.append({"path": e["path"], "rev": e.get("rev"),
                              "dom_ms": round(mut[mi]["t"] - e["t"], 2)})
    return {
        "events": len(ev),
        "ev_detail": ev_detail,
        "mutations": len(mut),
        "event_dom": percentiles(dom_lats),
        "event_paint": percentiles(paint_lats),
        "obs_event_dom": percentiles(obs_dom),
        "lat_entries": len(lat),
        "frame_apply": percentiles(frame_apply),
        "renders": collected["renderCount"],
        "blank_samples": len(collected["blanks"]),
        "blank_detail": collected["blanks"][:20],
        "href_clears": len(collected["hrefClear"]),
        "href_clear_detail": collected["hrefClear"][:20],
        "everSet": collected["everSet"],
        "minLen": collected["minLen"],
        "samples": len(collected["samples"]),
        "frame_responses": len(collected["frameLog"]),
        "frames_with_data": sum(1 for f in collected["frameLog"] if f["hasData"]),
        "distinct_shas": len({f["sha"] for f in collected["frameLog"] if f["sha"]}),
        "helloAt": collected["helloAt"],
        "frameFirstAt": collected["frameFirstAt"],
        "nframeshots": collected["nframeshots"],
        "imgs": collected["imgs"],
    }


def run_vdev(tag: str, shots: str, browser) -> dict:
    url = f"{WEBAPP}?token={VDEV_TOKEN}&port={VDEV_PORT}"
    ctx = browser.new_context(viewport={"width": 1500, "height": 1000})
    page = ctx.new_page()
    page.add_init_script(INIT_SCRIPT)
    page.goto(url, wait_until="domcontentloaded", timeout=20000)
    page.wait_for_function("document.getElementById('conn').classList.contains('conn-up')", timeout=15000)
    try:
        page.wait_for_function("window.__frameFirstAt !== undefined", timeout=8000)
    except Exception:
        pass
    page.wait_for_timeout(800)
    page.evaluate("window.__nore = 1")
    page.screenshot(path=os.path.join(shots, f"ds131-{tag}-vdev-00-baseline.png"))

    results = {"phase_script": None, "phase_stream": None}
    try:
        # ---- phase 1: scripted events (controls + moves) ----
        for delay, cmd, payload in SCRIPT:
            page.wait_for_timeout(int(delay * 1000))
            if cmd == "inject":
                inject(payload)
            else:
                parts = payload.split()
                vdevctl("move", parts[0], parts[1])
            page.wait_for_timeout(120)
        page.wait_for_timeout(1200)
        col = page.evaluate(COLLECT_JS)
        results["phase_script"] = analyze(col)
        results["phase_script"]["slots"] = vdev_slots()
        page.screenshot(path=os.path.join(shots, f"ds131-{tag}-vdev-01-after-script.png"))
        for m in page.locator("#deck g.module").all():
            cls = m.get_attribute("class") or ""
            mm = re.search(r"m-(\w+)", cls)
            if mm:
                try:
                    m.screenshot(path=os.path.join(shots, f"ds131-{tag}-vdev-mod-{mm.group(1)}.png"))
                except Exception:
                    pass

        # ---- phase 2: streaming window with concurrent events ----
        page.evaluate("window.__evLog = []; window.__mutLog = []; window.__blanks = []; window.__hrefClear = []; window.__samples = []; window.__frameLog = []; window.__latLog = [];")
        end = time.time() + STREAM_SECONDS
        for delay, cmd, payload in STREAM_SCRIPT:
            page.wait_for_timeout(int(delay * 1000))
            if cmd == "inject":
                inject(payload)
            else:
                parts = payload.split()
                vdevctl("move", parts[0], parts[1])
            if time.time() >= end:
                break
        page.wait_for_timeout(max(0, int((end - time.time()) * 1000)))
        col = page.evaluate(COLLECT_JS)
        results["phase_stream"] = analyze(col)
        results["phase_stream"]["nore"] = col.get("nore", page.evaluate("window.__nore"))
        page.screenshot(path=os.path.join(shots, f"ds131-{tag}-vdev-02-stream.png"))
    finally:
        # restore reference slots (best effort, like DS-129)
        for kind, slot in REF_SLOTS.items():
            if kind == "base":
                continue
            try:
                cur = vdev_slots()
                if cur.get(kind) != slot:
                    vdevctl("move", kind, slot)
                    time.sleep(1.2)
            except Exception:
                pass
        results["slots_restored"] = vdev_slots()
        page.screenshot(path=os.path.join(shots, f"ds131-{tag}-vdev-03-restored.png"))
        ctx.close()
    return results


def run_live(tag: str, shots: str, browser) -> dict:
    url = live_url()
    q = urllib.parse.parse_qs(urllib.parse.urlparse(url).query)
    port = q.get("port", [""])[0]
    token = q.get("token", [""])[0]
    ctx = browser.new_context(viewport={"width": 1500, "height": 1000})
    page = ctx.new_page()
    page.add_init_script(INIT_SCRIPT)
    page.goto(url, wait_until="domcontentloaded", timeout=20000)
    page.wait_for_function("document.getElementById('conn').classList.contains('conn-up')", timeout=15000)
    page.wait_for_timeout(1000)
    page.evaluate("window.__nore = 1")
    page.screenshot(path=os.path.join(shots, f"ds131-{tag}-live-00-open.png"))
    page.wait_for_timeout(LIVE_SECONDS * 1000)
    col = page.evaluate(COLLECT_JS)
    ctx.close()
    res = analyze(col)
    res["live_port"] = port
    res["token_prefix"] = token[:8]
    return res


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tag", default="run")
    ap.add_argument("--vdev-only", action="store_true")
    ap.add_argument("--live-only", action="store_true")
    ap.add_argument("--out", default=OUT)
    args = ap.parse_args()
    os.makedirs(SHOTS, exist_ok=True)
    shots = SHOTS

    from playwright.sync_api import sync_playwright
    import glob
    out = {"tag": args.tag, "webapp": WEBAPP}

    def launch(pw):
        try:
            return pw.chromium.launch(headless=True, args=["--no-sandbox"])
        except Exception:
            cands = sorted(glob.glob(os.path.expanduser(
                "~/.cache/ms-playwright/chromium-*/chrome-linux*/chrome")))
            cands += sorted(glob.glob(os.path.expanduser(
                "~/.cache/ms-playwright/chromium_headless_shell-*/chrome-headless-shell-linux64/chrome-headless-shell")))
            if not cands:
                raise
            return pw.chromium.launch(headless=True, args=["--no-sandbox"],
                                      executable_path=cands[-1])

    with sync_playwright() as pw:
        browser = launch(pw)
        if not args.live_only:
            print("== vdev phase ==", flush=True)
            out["vdev"] = run_vdev(args.tag, shots, browser)
            print(json.dumps({k: v for k, v in out["vdev"].items() if k.startswith("phase")}, indent=1)[:4000], flush=True)
        if not args.vdev_only:
            print("== live (read-only) phase ==", flush=True)
            out["live"] = run_live(args.tag, shots, browser)
            print(json.dumps(out["live"], indent=1)[:4000], flush=True)
        browser.close()

    if args.out:
        with open(args.out, "w") as f:
            json.dump(out, f, indent=1)
        print("wrote", args.out)
    # summary
    def brief(res):
        if not res:
            return "n/a"
        ep = res.get("event_paint") or {}
        return (f"events={res.get('events')} event->paint p50={ep.get('p50')} p95={ep.get('p95')} "
                f"max={ep.get('max')} ms | blank={res.get('blank_samples')} clears={res.get('href_clears')} "
                f"samples={res.get('samples')} renders={res.get('renders')} frames={res.get('frames_with_data')}")
    print(f"\nDS131 summary tag={args.tag}")
    if "vdev" in out:
        print(" vdev script :", brief(out["vdev"].get("phase_script")))
        print(" vdev stream :", brief(out["vdev"].get("phase_stream")))
        print(" vdev slots restored:", out["vdev"].get("slots_restored"))
    if "live" in out:
        print(f" live (port {out['live'].get('live_port')}, read-only):", brief(out["live"]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
