#!/usr/bin/env python3
"""stormguard — DS-166 health watcher for a running ds-daemon (stdlib only).

Samples every WINDOW seconds:
  (a) daemon event rate: subscribe on the control socket to /deck/*, /controls,
      /devices and count `event` lines (plus `dropped` counts) over the window;
      also read /telemetry (and /telemetry/router when DS-163 lands) for the
      router's own events_emitted/events_shed counters;
  (b) journal line rate of the deck-related user units (journalctl --user read);
  (c) system load (os.getloadavg).

When any threshold is exceeded for CONSECUTIVE_WINDOWS windows in a row, it
publishes one bus event (preferred topic deck/system/storm-detected; falls back to
app/stormguard/storm-detected while the daemon's closed SYSTEM_EVENTS list does not
know the event), writes <data-dir>/stormguard.json, and logs ONE alert line.

SAFETY RULES (the DS-163 storm lesson, 2026-11-29 15:27-15:32 system-wide stall):
  - stormguard NEVER restarts, stops or reloads any unit. It only reports; a human
    or a policy decides. (That is how storms multiply — the deckstack-watchdog lesson.)
  - It never writes state/config files or logs per-event in a loop: stormguard.json
    is written only when the rounded metrics changed or at most once per
    MIN_WRITE_INTERVAL_S, and log lines are emitted only on storm enter/clear
    transitions (plus at most one repeated alert per ALERT_REPEAT_S while storming).
  - All daemon interaction is read-only (hello/auth/subscribe/get); the only write
    op ever used is `emit` of the alert event, and only on a storm transition.
  - Missing socket / dead daemon is reported (daemon.up=false), never a crash;
    the process always exits 0 on normal shutdown.

Usage:
  stormguard.py                # run forever as a user service (10 s windows)
  stormguard.py --once         # one window, print metrics JSON, no side effects
  stormguard.py --selftest     # offline self-test with fake sources, no daemon needed
  stormguard.py --window 5 --runtime-dir /run/user/1000
Options: --socket PATH --token-file PATH --state-file PATH --units a,b,c
         --alert-topic deck/system/storm-detected (default; falls back to
         app/stormguard/storm-detected if the daemon rejects it)
"""

from __future__ import annotations

import argparse
import json
import os
import select
import signal
import socket
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone

WINDOW_S = 10.0                 # sampling window
EVENT_RATE_LIMIT = 100.0        # events per second over the window
JOURNAL_LINES_PER_MIN_LIMIT = 600.0
LOAD_FACTOR_LIMIT = 2.0         # load1 > LOAD_FACTOR_LIMIT * cpu_count
CONSECUTIVE_WINDOWS = 2         # windows a threshold must be exceeded in a row
MIN_WRITE_INTERVAL_S = 300.0    # min interval between stormguard.json writes
ALERT_REPEAT_S = 300.0          # min interval between repeated alert emits while storming

DEFAULT_UNITS = ("deckstack.service", "ds-antilight.service", "salon-deck.service")
SUBSCRIBE_PATHS = ("/deck/*", "/controls", "/devices")
PREFERRED_ALERT_TOPIC = "deck/system/storm-detected"
FALLBACK_ALERT_TOPIC = "app/stormguard/storm-detected"
CLIENT_NAME = "stormguard/1.0 (DS-166)"


class ControlError(Exception):
    """Control socket unreachable / protocol error — reported, never fatal."""


class ControlClient:
    """Minimal NDJSON control-socket client (docs/contracts/ipc.md §2, §6)."""

    def __init__(self, sock_path: str, token: str, timeout: float = 5.0):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(timeout)
        try:
            self.sock.connect(sock_path)
        except OSError as e:
            raise ControlError(f"connect {sock_path}: {e}") from e
        self.buf = b""
        self._id = 0
        self.timeout = timeout
        self._request({"op": "hello", "protocol": 1, "client": CLIENT_NAME})
        r = self._request({"op": "auth", "token": token, "scope": "admin"})
        if not r.get("ok"):
            raise ControlError(f"auth failed: {r}")

    def _request(self, obj: dict, timeout: float | None = None) -> dict:
        self._id += 1
        obj = dict(obj, id=self._id)
        self.sock.sendall((json.dumps(obj) + "\n").encode())
        deadline = time.monotonic() + (timeout if timeout is not None else self.timeout)
        while True:
            line = self._readline(deadline)
            if line is None:
                raise ControlError("timeout waiting for response")
            if line.get("id") == self._id:
                return line
            # events can arrive interleaved; a real client would dispatch them.

    def _readline(self, deadline: float) -> dict | None:
        while b"\n" not in self.buf:
            rem = deadline - time.monotonic()
            if rem <= 0:
                return None
            r, _, _ = select.select([self.sock], [], [], rem)
            if not r:
                return None
            try:
                d = self.sock.recv(65536)
            except OSError as e:
                raise ControlError(f"recv: {e}") from e
            if not d:
                raise ControlError("connection closed by daemon")
            self.buf += d
        raw, self.buf = self.buf.split(b"\n", 1)
        return json.loads(raw.decode())

    def subscribe(self, path: str) -> None:
        r = self._request({"op": "subscribe", "path": path})
        if not r.get("ok"):
            raise ControlError(f"subscribe {path}: {r}")

    def get(self, path: str) -> dict:
        return self._request({"op": "get", "path": path})

    def emit(self, topic: str, payload: dict) -> dict:
        return self._request({"op": "emit", "topic": topic, "payload": payload})

    def count_events_until(self, deadline: float) -> tuple[int, int]:
        """Count `event` lines and `dropped` counts until the deadline (monotonic)."""
        events = dropped = 0
        while True:
            rem = deadline - time.monotonic()
            if rem <= 0:
                break
            try:
                line = self._readline(time.monotonic() + rem)
            except ControlError:
                break
            if line is None:
                break
            op = line.get("op")
            if op == "event":
                events += 1
            elif op == "dropped":
                dropped += int(line.get("count", 0))
        return events, dropped

    def close(self) -> None:
        try:
            self.sock.close()
        except OSError:
            pass


def default_paths(runtime_dir: str) -> dict:
    data = os.path.join(runtime_dir, "deckstack")
    return {
        "socket": os.path.join(data, "daemon.sock"),
        "token": os.path.join(data, "token"),
        "state": os.path.join(data, "stormguard.json"),
    }


def read_token(path: str) -> str:
    with open(path, "r", encoding="utf-8") as f:
        return f.read().strip()


def _token_path_for(sock_path: str) -> str:
    """Token sits next to the socket: <data-dir>/token (ipc.md §3)."""
    return os.path.join(os.path.dirname(sock_path), "token")


def sample_events(sock_path: str, token: str | None, window_s: float) -> dict:
    """(a) event rate over the window + /telemetry snapshot. Read-only."""
    if token is None:
        try:
            token = read_token(_token_path_for(sock_path))
        except OSError as e:
            return {"up": False, "error": f"token unreadable: {e}", "events": None,
                    "dropped": None, "events_per_s": None, "telemetry": None}
    try:
        c = ControlClient(sock_path, token, timeout=5.0)
    except (ControlError, OSError) as e:
        return {"up": False, "error": str(e), "events": None, "dropped": None,
                "events_per_s": None, "telemetry": None}
    try:
        for p in SUBSCRIBE_PATHS:
            c.subscribe(p)
        telemetry = None
        try:
            r = c.get("/telemetry")
            if r.get("ok"):
                telemetry = r.get("result", {}).get("value")
        except ControlError:
            pass
        router = None
        if isinstance(telemetry, dict):
            router = telemetry.get("router")
        if router is None:
            try:  # DS-163 may expose /telemetry/router directly
                r = c.get("/telemetry/router")
                if r.get("ok"):
                    router = r.get("result", {}).get("value")
            except ControlError:
                pass
        events, dropped = c.count_events_until(time.monotonic() + window_s)
        return {"up": True, "events": events, "dropped": dropped,
                "events_per_s": round((events + dropped) / window_s, 2) if window_s else None,
                "telemetry_router": router}
    except (ControlError, OSError) as e:
        return {"up": False, "error": str(e), "events": None, "dropped": None,
                "events_per_s": None, "telemetry": None}
    finally:
        c.close()


def sample_journal(window_s: float, units: tuple[str, ...]) -> dict:
    """(b) journal line rate per unit, lines/min over the window. Read-only."""
    out = {}
    for u in units:
        try:
            p = subprocess.run(
                ["journalctl", "--user", "--no-pager", "-q", "-o", "cat",
                 "-u", u, "--since", f"{max(1, round(window_s))} seconds ago"],
                capture_output=True, text=True, timeout=window_s + 15,
            )
            n = len([ln for ln in p.stdout.splitlines() if ln.strip()])
            out[u] = round(n / window_s * 60.0, 1)
        except (FileNotFoundError, subprocess.TimeoutExpired, OSError) as e:
            out[u] = None  # journalctl missing / unit unknown — report, don't crash
            out[u + ":error"] = str(e)
    return out


def sample_load() -> dict:
    cpus = os.cpu_count() or 1
    load1 = os.getloadavg()[0]
    return {"load1": round(load1, 2), "cpu_count": cpus,
            "load_per_cpu": round(load1 / cpus, 3)}


def evaluate(daemon: dict, journal: dict, load: dict) -> dict:
    """Threshold evaluation for one window; returns metrics + breaches."""
    breaches = []
    if daemon.get("up") and daemon.get("events_per_s") is not None:
        if daemon["events_per_s"] > EVENT_RATE_LIMIT:
            breaches.append({"metric": "event_rate_per_s",
                             "value": daemon["events_per_s"], "limit": EVENT_RATE_LIMIT})
    for u, v in journal.items():
        if u.endswith(":error") or v is None:
            continue
        if v > JOURNAL_LINES_PER_MIN_LIMIT:
            breaches.append({"metric": f"journal_lines_per_min[{u}]", "value": v,
                             "limit": JOURNAL_LINES_PER_MIN_LIMIT})
    if load.get("load_per_cpu", 0) > LOAD_FACTOR_LIMIT:
        breaches.append({"metric": "load1_per_cpu", "value": load["load_per_cpu"],
                         "limit": LOAD_FACTOR_LIMIT})
    return {"breaches": breaches, "storm": False}  # storm decided by caller (consecutive)


class Stormguard:
    def __init__(self, args, event_sampler=None, journal_sampler=None,
                 load_sampler=None, emitter=None, logger=None, state_path=None):
        self.args = args
        self.paths = default_paths(args.runtime_dir)
        if args.socket:
            self.paths["socket"] = args.socket
        if args.token_file:
            self.paths["token"] = args.token_file
        if state_path:
            self.paths["state"] = state_path
        elif args.state_file:
            self.paths["state"] = args.state_file
        self.event_sampler = event_sampler or (
            lambda w: sample_events(self.paths["socket"], None, w))
        self.journal_sampler = journal_sampler or (
            lambda w: sample_journal(w, tuple(args.units.split(","))))
        self.load_sampler = load_sampler or sample_load
        self.emitter = emitter or self._real_emit
        self.log = logger or (lambda msg: print(msg, file=sys.stderr, flush=True))
        self.consec: dict[str, int] = {}
        self.storm = False
        self.last_alert = 0.0
        self.last_write = 0.0
        self.last_written: dict | None = None
        self._alert_topic: str | None = None
        self._token: str | None = None

    def _token_value(self) -> str:
        if self._token is None:
            self._token = read_token(self.paths["token"])
        return self._token

    def _real_emit(self, topic: str, payload: dict) -> dict:
        try:
            c = ControlClient(self.paths["socket"], self._token_value())
        except (ControlError, OSError) as e:
            return {"ok": False, "error": str(e)}
        try:
            r = c.emit(topic, payload)
            if not r.get("ok") and topic == PREFERRED_ALERT_TOPIC and \
                    "unknown deck/system event" in str(r.get("error", {})):
                # daemon's SYSTEM_EVENTS is a closed list (router/topics.rs); use the
                # free-form app/ namespace until the daemon adds the event
                self._alert_topic = FALLBACK_ALERT_TOPIC
                r = c.emit(FALLBACK_ALERT_TOPIC, payload)
            return r
        finally:
            c.close()

    def alert_topic(self) -> str:
        return self._alert_topic or self.args.alert_topic

    def run_window(self) -> dict:
        w = self.args.window
        t0 = time.time()
        daemon = self.event_sampler(w)
        journal = self.journal_sampler(w)
        load = self.load_sampler()
        # if the event window ran long, the journal/load sample is still valid
        ev = evaluate(daemon, journal, load)
        breaches = ev["breaches"]
        for b in breaches:
            self.consec[b["metric"]] = self.consec.get(b["metric"], 0) + 1
        for m in list(self.consec):
            if not any(b["metric"] == m for b in breaches):
                self.consec.pop(m, None)
        storm = any(n >= CONSECUTIVE_WINDOWS for n in self.consec.values())
        metrics = {
            "ts": datetime.now(timezone.utc).isoformat(timespec="seconds"),
            "window_s": w,
            "elapsed_s": round(time.time() - t0, 2),
            "daemon": daemon,
            "journal_lines_per_min": journal,
            "load": load,
            "breaches": breaches,
            "consecutive": dict(self.consec),
            "storm": storm,
            "alert_topic": self.alert_topic(),
        }
        if not self.args.once:
            self._side_effects(metrics, storm)
        return metrics

    def _side_effects(self, metrics: dict, storm: bool) -> None:
        now = time.time()
        was_storm = self.storm
        self.storm = storm
        # change-detected, interval-capped state write (HARD RULE: no per-loop writes)
        rounded = {k: metrics[k] for k in ("daemon", "journal_lines_per_min", "load",
                                           "breaches", "storm")}
        rounded["daemon"] = {k: v for k, v in (metrics["daemon"] or {}).items()
                             if k in ("up", "events", "dropped", "events_per_s")}
        if (rounded != self.last_written and
                (now - self.last_write >= MIN_WRITE_INTERVAL_S or storm != was_storm)):
            self._write_state(metrics)
        # alert: ONE line + ONE emit on entering a storm; repeated at most every
        # ALERT_REPEAT_S while it persists; ONE cleared line when it ends
        if storm and (not was_storm or now - self.last_alert >= ALERT_REPEAT_S):
            payload = {"metrics": metrics, "thresholds": {
                "event_rate_per_s": EVENT_RATE_LIMIT,
                "journal_lines_per_min": JOURNAL_LINES_PER_MIN_LIMIT,
                "load1_per_cpu": LOAD_FACTOR_LIMIT,
                "consecutive_windows": CONSECUTIVE_WINDOWS}}
            r = self.emitter(self.alert_topic(), payload)
            self.last_alert = now
            self.log(f"ALERT deck storm detected: breaches={metrics['breaches']} "
                     f"emit={r.get('ok')} topic={self.alert_topic()} "
                     f"(stormguard reports only — it never restarts units)")
        elif storm and was_storm:
            pass  # already alerted; repeat cap applies
        elif was_storm and not storm:
            self.log("storm cleared: all metrics back under threshold "
                     "(stormguard reports only — it never restarts units)")

    def _write_state(self, metrics: dict) -> None:
        path = self.paths["state"]
        try:
            os.makedirs(os.path.dirname(path), exist_ok=True)
            fd, tmp = tempfile.mkstemp(dir=os.path.dirname(path),
                                       prefix=".stormguard-", suffix=".json")
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                json.dump(metrics, f, indent=1, sort_keys=True)
                f.write("\n")
            os.chmod(tmp, 0o600)
            os.replace(tmp, path)
            self.last_write = time.time()
            self.last_written = {k: metrics[k] for k in
                                 ("daemon", "journal_lines_per_min", "load", "breaches", "storm")}
        except OSError as e:
            self.log(f"stormguard: could not write {path}: {e}")

    def loop(self) -> int:
        stop = {"flag": False}

        def _sig(_s, _f):
            stop["flag"] = True

        signal.signal(signal.SIGTERM, _sig)
        signal.signal(signal.SIGINT, _sig)
        while not stop["flag"]:
            try:
                self.run_window()
            except Exception as e:  # never crash the service on a sampling error
                self.log(f"stormguard: window failed (reported, not fatal): {e}")
            # sleep out the remainder of the window
            time.sleep(max(0.0, self.args.window - 0.5))
        return 0


def selftest() -> int:
    """Offline self-test: fake sources, temp state dir, no daemon, no journalctl."""
    import tempfile as _tf
    ok = True

    def check(name, cond):
        nonlocal ok
        print(f"  [{'ok' if cond else 'FAIL'}] {name}")
        ok = ok and cond

    print("selftest: storm path (high event rate + journal + load for 2 windows)")
    with _tf.TemporaryDirectory() as td:
        state = os.path.join(td, "stormguard.json")
        emitted: list[tuple[str, dict]] = []
        logs: list[str] = []
        storm_sampler = lambda w: {"up": True, "events": int(w * 500), "dropped": 0,
                                   "events_per_s": 500.0, "telemetry_router": None}
        journal_sampler = lambda w: {"deckstack.service": 99999.0}
        load_sampler = lambda: {"load1": 64.0, "cpu_count": 4, "load_per_cpu": 16.0}
        sg = Stormguard(argparse.Namespace(
            runtime_dir=td, socket=None, token_file=None, state_file=state,
            units="deckstack.service", window=0.05, once=False, alert_topic=PREFERRED_ALERT_TOPIC),
            event_sampler=storm_sampler, journal_sampler=journal_sampler,
            load_sampler=load_sampler,
            emitter=lambda t, p: emitted.append((t, p)) or {"ok": True},
            logger=logs.append, state_path=state)
        m1 = sg.run_window()
        check("window 1: breaches detected, not yet storm (consecutive=1)",
              m1["breaches"] and not m1["storm"] and m1["consecutive"])
        check("no alert on first breach window", not emitted and not logs)
        m2 = sg.run_window()
        check("window 2: storm=True after 2 consecutive windows", m2["storm"])
        check("exactly one alert emitted on storm entry", len(emitted) == 1)
        check("exactly one ALERT log line", len(logs) == 1 and logs[0].startswith("ALERT"))
        check("state file written", os.path.exists(state))
        m3 = sg.run_window()
        check("window 3 (still storming): no repeated alert within cap",
              m3["storm"] and len(emitted) == 1 and len(logs) == 1)
        # recovery
        sg.event_sampler = lambda w: {"up": True, "events": 0, "dropped": 0,
                                      "events_per_s": 0.0, "telemetry_router": None}
        sg.journal_sampler = lambda w: {"deckstack.service": 0.0}
        sg.load_sampler = lambda: {"load1": 0.5, "cpu_count": 4, "load_per_cpu": 0.125}
        m4 = sg.run_window()
        m5 = sg.run_window()
        check("after 2 clean windows storm cleared and ONE cleared line logged",
              not m5["storm"] and len(logs) == 2 and logs[1].startswith("storm cleared"))
        check("no extra emits on clear", len(emitted) == 1)

    print("selftest: daemon-down path (missing socket must not crash)")
    with _tf.TemporaryDirectory() as td:
        sg = Stormguard(argparse.Namespace(
            runtime_dir=td, socket=os.path.join(td, "nope.sock"),
            token_file=os.path.join(td, "nope-token"), state_file=None,
            units="deckstack.service", window=0.05, once=True, alert_topic=PREFERRED_ALERT_TOPIC),
            journal_sampler=lambda w: {"deckstack.service": 0.0},
            load_sampler=lambda: {"load1": 0.5, "cpu_count": 4, "load_per_cpu": 0.125})
        m = sg.run_window()
        check("--once with daemon down: up=False, no breaches, exit path clean",
              m["daemon"]["up"] is False and m["breaches"] == [])

    print("selftest: real sampler against a missing socket reports down, no exception")
    r = sample_events("/nonexistent/daemon.sock", "x", 0.05)
    check("sample_events returns up=False", r["up"] is False and "error" in r)

    print("SELFTEST " + ("OK" if ok else "FAILED"))
    return 0 if ok else 1


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(
        description="DS-166 stormguard health watcher (reports only — never restarts units)")
    ap.add_argument("--once", action="store_true",
                    help="run one sampling window, print metrics JSON, no side effects")
    ap.add_argument("--selftest", action="store_true", help="offline self-test, exit 0/1")
    ap.add_argument("--window", type=float, default=WINDOW_S, help="sampling window seconds")
    ap.add_argument("--runtime-dir", default=os.environ.get(
        "XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}"), help="runtime dir holding deckstack/")
    ap.add_argument("--socket", help="override control socket path")
    ap.add_argument("--token-file", help="override token file path")
    ap.add_argument("--state-file", help="override stormguard.json path")
    ap.add_argument("--units", default=",".join(DEFAULT_UNITS),
                    help="comma-separated user units for the journal sample")
    ap.add_argument("--alert-topic", default=PREFERRED_ALERT_TOPIC,
                    help="preferred alert topic (falls back to app/stormguard/storm-detected)")
    args = ap.parse_args(argv)

    if args.selftest:
        return selftest()

    sg = Stormguard(args)
    if args.once:
        m = sg.run_window()  # read-only: no emit, no state write in --once
        print(json.dumps(m, indent=1, sort_keys=True))
        return 0
    return sg.loop()


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
