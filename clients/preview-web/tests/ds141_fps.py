#!/usr/bin/env python3
"""ds141_fps.py — DS-141 harness: frame-stream FPS + event->screen latency over /preview/ws.

Speaks the preview WebSocket directly (stdlib-only minimal RFC 6455 client, no
deps) and measures, per ticket DS-141:

  poll mode   — for a target (`keys` | `dial`), send `{"op":"frame",...}` every
                `--interval` ms (default 140 = app.js FRAME_POLL_MS) for
                `--seconds` and record every `preview.frame` response:
                count, inter-response gap min/mean/p95/max, response FPS,
                per-op request->response RTT (exposes the daemon-side
                re-encode cost of the frame op), distinct sha256 count and
                the sha-change rate (content FPS).
  latency mode— poll a target fast (default 20 ms), run one event command
                (`ds set <path> <value>`) at t0 and report the time until the
                first `preview.frame` whose sha256 differs from the baseline
                sha (event->screen latency as the preview stream sees it).
                Trials repeat with alternating values.

How to run (repo root; vdev demo daemon running):

    python3 clients/preview-web/tests/ds141_fps.py poll --port 39955 \
        --token dace7377…a7fa6 --targets keys --seconds 30 --interval 140 --out /tmp/ds141-vdev-a.json
    python3 clients/preview-web/tests/ds141_fps.py poll --port 37825 --token … \
        --targets keys,dial --seconds 30 --interval 140 --out /tmp/ds141-live.json
    python3 clients/preview-web/tests/ds141_fps.py latency --port 39955 --token … \
        --socket /tmp/ds121-demo/daemon.sock --token-file /tmp/ds121-demo/token \
        --target keys --path /controls/panel/image \
        --values '{"kind":"file","path":"…/examples/key.png"}' '{"kind":"file","path":"…/b.png"}' \
        --trials 5 --out /tmp/ds141-lat.json

Env overrides: DS141_VDEV_PORT/TOKEN, DS141_LIVE_PORT/TOKEN (live port read
from `ds-preview-link` when not given), DS141_OUT.
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import socket
import statistics
import struct
import subprocess
import sys
import time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))
DS_BIN = os.path.join(REPO, "target", "debug", "ds")
VDEV_PORT = int(os.environ.get("DS141_VDEV_PORT", "39955"))
VDEV_TOKEN = os.environ.get(
    "DS141_VDEV_TOKEN",
    "dace73774761fe86d712982550059c118bdf01ba109978ba94fde760695a7fa6",
)


# --------------------------------------------------------------------------
# minimal websocket client (text frames only, client-masked)
# --------------------------------------------------------------------------
class Ws:
    def __init__(self, host: str, port: int, path: str, timeout: float = 30.0):
        self.s = socket.create_connection((host, port), timeout=timeout)
        key = base64.b64encode(os.urandom(16)).decode()
        req = (
            f"GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\n"
            "Upgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        self.s.sendall(req.encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.s.recv(4096)
            if not chunk:
                raise ConnectionError("handshake EOF")
            buf += chunk
        head, self.buf = buf.split(b"\r\n\r\n", 1)
        if b" 101" not in head.split(b"\r\n")[0]:
            raise ConnectionError(f"handshake refused: {head[:120]!r}")

    def send_text(self, payload: str) -> None:
        data = payload.encode()
        mask = os.urandom(4)
        n = len(data)
        hdr = bytearray([0x81])
        if n < 126:
            hdr.append(0x80 | n)
        elif n < 65536:
            hdr.append(0x80 | 126)
            hdr += struct.pack(">H", n)
        else:
            hdr.append(0x80 | 127)
            hdr += struct.pack(">Q", n)
        hdr += mask
        self.s.sendall(bytes(hdr) + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def _need(self, n: int):
        while len(self.buf) < n:
            chunk = self.s.recv(65536)
            if not chunk:
                raise EOFError("ws closed")
            self.buf += chunk
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def recv_msg(self):
        """Returns one (opcode, payload) — control frames handled inline."""
        while True:
            hdr = self._need(2)
            op = hdr[0] & 0x0F
            n = hdr[1] & 0x7F
            if n == 126:
                n = struct.unpack(">H", self._need(2))[0]
            elif n == 127:
                n = struct.unpack(">Q", self._need(8))[0]
            data = self._need(n)
            if op == 0x9:  # ping -> pong
                self.send_text(data.decode("utf-8", "replace"))
                continue
            if op == 0x8:
                raise EOFError("server close")
            return op, data


def percentile(xs, p):
    if not xs:
        return None
    xs = sorted(xs)
    k = max(0, min(len(xs) - 1, round((p / 100.0) * (len(xs) - 1))))
    return xs[k]


# --------------------------------------------------------------------------
# measurements
# --------------------------------------------------------------------------
def poll(port: int, token: str, targets, seconds: float, interval_ms: int) -> dict:
    import select

    ws = Ws("127.0.0.1", port, f"/preview/ws?token={token}", timeout=0.2)
    per = {t: {"t": [], "sha": [], "rtt": [], "t_req": {}} for t in targets}
    seq = 0
    start = time.monotonic()
    start_wall = time.time()
    end = start + seconds
    next_send = start
    while True:
        now = time.monotonic()
        if now >= end:
            break
        if now >= next_send:
            for t in targets:
                rid = 10_000 + seq
                ws.send_text(json.dumps({"id": rid, "op": "frame", "target": t}))
                per[t]["t_req"][rid] = time.monotonic()
            seq += 1
            next_send = now + interval_ms / 1000.0
        wait = max(0.0, min(next_send, end) - time.monotonic())
        r, _, _ = select.select([ws.s], [], [], wait)
        if not r:
            continue
        try:
            op, data = ws.recv_msg()
        except (TimeoutError, socket.timeout):
            continue
        m = json.loads(data)
        if m.get("op") != "preview.frame":
            continue
        t = m.get("target")
        if t not in per:
            continue
        rid = m.get("id")
        rtt = None
        if rid in per[t]["t_req"]:
            rtt = (time.monotonic() - per[t]["t_req"].pop(rid)) * 1000.0
        per[t]["t"].append(time.monotonic())
        per[t]["sha"].append(m.get("sha256"))
        if rtt is not None:
            per[t]["rtt"].append(rtt)
    out = {}
    for t, d in per.items():
        ts = d["t"]
        gaps = [(b - a) * 1000.0 for a, b in zip(ts, ts[1:])]
        shas = [s for s in d["sha"] if s]
        distinct = sorted(set(shas))
        dur = (ts[-1] - ts[0]) if len(ts) > 1 else 0.0
        changes = []
        last = None
        for s, tt in zip(d["sha"], ts):
            if s != last:
                changes.append({"t_rel_ms": round((tt - ts[0]) * 1000, 1), "wall": start_wall + (tt - ts[0]), "sha": (s or "")[:16]})
                last = s
        out[t] = {
            "responses": len(ts),
            "duration_s": round(dur, 3),
            "response_fps": round(len(ts) / dur, 2) if dur else None,
            "gap_ms_min": round(min(gaps), 2) if gaps else None,
            "gap_ms_mean": round(statistics.mean(gaps), 2) if gaps else None,
            "gap_ms_p95": round(percentile(gaps, 95), 2) if gaps else None,
            "gap_ms_max": round(max(gaps), 2) if gaps else None,
            "rtt_ms_min": round(min(d["rtt"]), 2) if d["rtt"] else None,
            "rtt_ms_mean": round(statistics.mean(d["rtt"]), 2) if d["rtt"] else None,
            "rtt_ms_p95": round(percentile(d["rtt"], 95), 2) if d["rtt"] else None,
            "rtt_ms_max": round(max(d["rtt"]), 2) if d["rtt"] else None,
            "distinct_sha": len(distinct),
            "content_fps": round((len(distinct) - 1) / dur, 2) if dur and len(distinct) > 1 else 0.0,
            "first_sha": distinct[0][:16] if distinct else None,
            "sha_changes": changes,
        }
    return {"start_wall": start_wall, "targets": out}


def latency(port, token, target, interval_ms, socket_path, token_file,
            path, values, trials, settle_s=1.0) -> dict:
    """One event = `ds set <path> <value>`; latency = t(first changed-sha frame) - t0."""
    ws = Ws("127.0.0.1", port, f"/preview/ws?token={token}", timeout=5.0)
    seq = 0

    def one(op_msg):
        nonlocal seq
        ws.send_text(json.dumps({"id": 20_000 + seq, "op": "frame", "target": target}))
        rid = 20_000 + seq
        seq += 1
        while True:
            op, data = ws.recv_msg()
            m = json.loads(data)
            if m.get("op") == "preview.frame" and m.get("id") == rid:
                return time.monotonic(), m.get("sha256")

    # settle: baseline sha
    t0, base = one(None)
    time.sleep(settle_s)
    t0, base = one(None)
    results = []
    for i in range(trials):
        val = values[i % len(values)]
        t_send = time.monotonic()
        subprocess.run(
            [DS_BIN, "--socket", socket_path, "--token-file", token_file, "set", path, val],
            check=True, capture_output=True, text=True,
        )
        t_set_done = time.monotonic()
        changed_at = None
        changed_sha = None
        deadline = t_send + 10.0
        while time.monotonic() < deadline:
            t, sha = one(None)
            if sha is not None and sha != base:
                changed_at = t
                changed_sha = sha
                break
            time.sleep(interval_ms / 1000.0)
        results.append({
            "trial": i,
            "value": val,
            "event_sent_to_daemon_ms": round((t_set_done - t_send) * 1000, 1),
            "latency_ms": round((changed_at - t_send) * 1000, 1) if changed_at else None,
            "changed_sha": (changed_sha or "")[:16],
        })
        base = changed_sha if changed_sha else base
        time.sleep(0.3)
    return {"target": target, "path": path, "baseline_sha": (base or "")[:16], "trials": results}


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    sub = ap.add_subparsers(dest="mode", required=True)
    p = sub.add_parser("poll")
    p.add_argument("--port", type=int, default=VDEV_PORT)
    p.add_argument("--token", default=VDEV_TOKEN)
    p.add_argument("--targets", default="keys")
    p.add_argument("--seconds", type=float, default=30.0)
    p.add_argument("--interval", type=int, default=140, help="poll interval ms (app.js FRAME_POLL_MS=140)")
    p.add_argument("--out", default=os.environ.get("DS141_OUT"))
    l = sub.add_parser("latency")
    l.add_argument("--port", type=int, default=VDEV_PORT)
    l.add_argument("--token", default=VDEV_TOKEN)
    l.add_argument("--target", default="keys")
    l.add_argument("--interval", type=int, default=20)
    l.add_argument("--socket", default="/tmp/ds121-demo/daemon.sock")
    l.add_argument("--token-file", default="/tmp/ds121-demo/token")
    l.add_argument("--path", required=True)
    l.add_argument("--values", nargs="+", required=True, help="alternating ds set values")
    l.add_argument("--trials", type=int, default=5)
    l.add_argument("--out", default=os.environ.get("DS141_OUT"))
    args = ap.parse_args()

    if args.mode == "poll":
        targets = [t.strip() for t in args.targets.split(",") if t.strip()]
        polled = poll(args.port, args.token, targets, args.seconds, args.interval)
        res = {"mode": "poll", "port": args.port, "interval_ms": args.interval,
               "seconds": args.seconds, "start_wall": polled["start_wall"], "targets": polled["targets"]}
    else:
        res = latency(args.port, args.token, args.target, args.interval, args.socket,
                      args.token_file, args.path, args.values, args.trials)
        res = {"mode": "latency", "port": args.port, **res}
    print(json.dumps(res, indent=2))
    if args.out:
        with open(args.out, "w") as f:
            json.dump(res, f, indent=2)
        print(f"wrote {args.out}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
