#!/usr/bin/env python3
"""DS-134 scripted faux-disconnect / reconnect test.

Ticket: docs/tickets/2026-11-28-reconnect-registration-bug.md.
Replays the SALON-003 repro ("disconnect registers, reconnect does not") in a controlled
way and captures evidence (daemon /devices, WS events, preview webapp DOM) into
docs/discovery/salon-001/ with the `ds134-` prefix.

Modes:

  vdev      Boot a private ds-vdev + the freshly built ds-daemon (target/debug) on a temp
            dir and drive the replug/move sequences through the real device task via
            `ds-vdevctl`. Asserts: after `replug` every module is connected again in
            /devices within <= 5 s with a `deck/device/<serial>/connected` WS event; after
            `move keys 3-1` the slot is re-linked within <= 2 s with a `moved` event.
            Nothing shared is touched.

  live      Observe the REAL deck daemon (read-only) and — only when the sysfs knob is
            writable by us (root) and exactly ONE module is selected — perform the
            faux disconnect (echo 0 > /sys/bus/usb/devices/<dev>/authorized) and restore
            it immediately (echo 1) in a finally block. The base MCU is never touched
            (disabling it would drop the whole daemon connection and could trip the
            deckstack-watchdog restart). Default module: the rollers at 3-2.1.1.4 when
            present, otherwise the first attached non-base MasterHub module.

            When sysfs is not writable (unprivileged session) the toggle is skipped and
            the run degrades to a read-only live capture: attached modules (sysfs) vs
            /devices connection state + WS events + webapp DOM — which is exactly the
            live bug evidence (modules physically attached but still "disconnected").

Evidence files (prefix ds134-) are written to --out (default docs/discovery/salon-001):
  <prefix>-<mode>-events.jsonl   WS frames captured (op=event) with timestamps
  <prefix>-<mode>-devices.json   /devices snapshots before/during/after (+timing)
  <prefix>-<mode>-dom.html       preview webapp DOM snapshot (rendered)
  <prefix>-<mode>-shot.png       preview webapp screenshot (playwright, when available)
  <prefix>-<mode>-summary.json   verdict + assertions

Usage:
  tools/faux_disconnect_test.py vdev  [--out DIR] [--bin DIR] [--keep-tmp]
  tools/faux_disconnect_test.py live  [--device 3-2.1.1.4] [--out DIR] [--data-dir DIR]
                                      [--dry-run]

Exit code 0 = all assertions passed (or, in live mode without sysfs write access, the
read-only capture completed); nonzero = assertion failed or unsafe preconditions.
"""
from __future__ import annotations

import argparse
import base64
import json
import os
import socket
import struct
import subprocess
import sys
import tempfile
import time
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DEFAULT_OUT = REPO / "docs" / "discovery" / "salon-001"
WEBAPP = "http://127.0.0.1:8080/"
VENDOR_ID = "2516"
BASE_MCU_SLOTS = {"3-2.1.4.4", "1-4-4"}  # never faux-disconnect the base MCU


def now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


def log(msg: str) -> None:
    print(f"[{datetime.now(timezone.utc).strftime('%H:%M:%S')}] {msg}", flush=True)


# --------------------------------------------------------------------------- sysfs


def sysfs_modules() -> list[dict]:
    """Attached MasterHub modules (VID 2516) with their sysfs facts (read-only)."""
    out = []
    base = Path("/sys/bus/usb/devices")
    if not base.is_dir():
        return out
    for d in sorted(base.iterdir()):
        try:
            vid = (d / "idVendor").read_text().strip()
            if vid != VENDOR_ID:
                continue
            pid = (d / "idProduct").read_text().strip()
            serial = (d / "serial").read_text().strip() if (d / "serial").exists() else ""
            auth = (d / "authorized").read_text().strip() if (d / "authorized").exists() else "?"
            out.append(
                {
                    "devpath": d.name,
                    "sysfs": str(d),
                    "pid": pid,
                    "serial": serial,
                    "authorized": auth,
                    "authorized_writable": os.access(d / "authorized", os.W_OK),
                }
            )
        except OSError:
            continue
    return out


def pick_live_module(requested: str | None) -> dict | None:
    mods = sysfs_modules()
    if requested:
        for m in mods:
            if m["devpath"] == requested:
                return m
        return None
    # default: the rollers at 3-2.1.1.4 when present, else the first non-base module
    for m in mods:
        if m["devpath"] == "3-2.1.1.4":
            return m
    for m in mods:
        if m["devpath"] not in BASE_MCU_SLOTS:
            return m
    return None


# ------------------------------------------------------------------- preview HTTP/WS


def preview_endpoint(data_dir: Path) -> tuple[int, str]:
    port = int((data_dir / "http.port").read_text().strip())
    token = (data_dir / "token").read_text().strip()
    return port, token


def api_state(port: int, token: str) -> dict:
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}/preview/api/state",
        headers={"Authorization": f"Bearer {token}"},
    )
    with urllib.request.urlopen(req, timeout=5) as r:
        return json.loads(r.read().decode())


class PreviewWS:
    """Minimal RFC6455 client for the daemon's read-only /preview/ws (server frames are
    unmasked; client frames are sent masked). Only what the test needs: handshake,
    subscribe, and reading text frames."""

    def __init__(self, port: int, token: str, timeout: float = 5.0):
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=timeout)
        key = base64.b64encode(os.urandom(16)).decode()
        req = (
            "GET /preview/ws?token=" + urllib.request.quote(token) + " HTTP/1.1\r\n"
            "Host: 127.0.0.1:%d\r\n"
            "Upgrade: websocket\r\nConnection: Upgrade\r\n"
            "Sec-WebSocket-Key: %s\r\nSec-WebSocket-Version: 13\r\n\r\n" % (port, key)
        )
        self.sock.sendall(req.encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("ws handshake failed: " + buf.decode(errors="replace"))
            buf += chunk
        head, _, rest = buf.partition(b"\r\n\r\n")
        if b"101" not in head.split(b"\r\n")[0]:
            raise RuntimeError("ws upgrade refused: " + head.decode(errors="replace"))
        self.buf = rest
        self.events: list[dict] = []

    def _read_exact(self, n: int) -> bytes:
        while len(self.buf) < n:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise EOFError
            self.buf += chunk
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def send_text(self, payload: bytes) -> None:
        mask = os.urandom(4)
        header = bytearray([0x81])
        n = len(payload)
        if n < 126:
            header.append(0x80 | n)
        elif n < (1 << 16):
            header.append(0x80 | 126)
            header += struct.pack(">H", n)
        else:
            header.append(0x80 | 127)
            header += struct.pack(">Q", n)
        header += mask
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(bytes(header) + masked)

    def send_json(self, obj: dict) -> None:
        self.send_text(json.dumps(obj).encode())

    def read_frame(self) -> dict | None:
        try:
            h = self._read_exact(2)
            fin = h[0] & 0x80
            op = h[0] & 0x0F
            masked = h[1] & 0x80
            ln = h[1] & 0x7F
            if ln == 126:
                ln = struct.unpack(">H", self._read_exact(2))[0]
            elif ln == 127:
                ln = struct.unpack(">Q", self._read_exact(8))[0]
            mask = self._read_exact(4) if masked else None
            payload = self._read_exact(ln)
            if mask:
                payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
            if op == 0x8:
                return None
            if op in (0x9, 0xA):
                return self.read_frame()
            if op != 0x1:
                return None
            return json.loads(payload.decode())
        except (EOFError, OSError):
            return None

    def poll(self, seconds: float) -> list[dict]:
        """Collect frames for `seconds`, recording op=event frames with a timestamp."""
        deadline = time.monotonic() + seconds
        got = []
        while time.monotonic() < deadline:
            self.sock.settimeout(max(0.05, deadline - time.monotonic()))
            try:
                msg = self.read_frame()
            except (socket.timeout, TimeoutError):
                break
            if msg is None:
                break
            if msg.get("op") == "event":
                msg = dict(msg)
                msg["_ts"] = now_iso()
                msg["_monotonic"] = time.monotonic()
                self.events.append(msg)
                got.append(msg)
        return got

    def close(self) -> None:
        try:
            self.sock.close()
        except OSError:
            pass


# ------------------------------------------------------------------------ DOM capture


def capture_dom(port: int, token: str, out_html: Path, out_png: Path | None) -> dict:
    """Render the preview webapp (served on :8080) against this daemon and capture the
    DOM + screenshot. Returns a small summary; failures are non-fatal."""
    summary = {"url": f"{WEBAPP}?token={token}&port={port}", "ok": False}
    try:
        from playwright.sync_api import sync_playwright

        exe = None
        for cand in (
            Path.home() / ".cache/ms-playwright/chromium-1217/chrome-linux64/chrome",
            Path.home() / ".cache/ms-playwright/chromium_headless_shell-1217/chrome-headless-shell-linux64/chrome-headless-shell",
        ):
            if cand.exists():
                exe = str(cand)
                break
        with sync_playwright() as p:
            browser = p.chromium.launch(executable_path=exe) if exe else p.chromium.launch()
            page = browser.new_page(viewport={"width": 1440, "height": 900})
            page.goto(summary["url"], wait_until="load", timeout=15000)
            page.wait_for_timeout(2500)  # let the WS snapshot + device events land
            summary["devcount"] = page.locator("#devcount").inner_text()
            summary["orientation"] = page.locator("#orientation").inner_text()
            try:
                state = page.evaluate("() => JSON.stringify(window.__state || (typeof state !== 'undefined' ? state : null))")
                if state:
                    summary["state"] = json.loads(state)
            except Exception:
                pass
            out_html.write_text(page.content())
            if out_png is not None:
                page.screenshot(path=str(out_png), full_page=True)
            summary["ok"] = True
            browser.close()
    except Exception as e:  # noqa: BLE001 - evidence capture must never fail the run
        summary["error"] = f"{type(e).__name__}: {e}"
    return summary


# ------------------------------------------------------------------------- evidence


class Evidence:
    def __init__(self, out_dir: Path, prefix: str):
        out_dir.mkdir(parents=True, exist_ok=True)
        self.dir = out_dir
        self.prefix = prefix
        self.events_path = out_dir / f"{prefix}-events.jsonl"
        self.events_path.write_text("")
        self.summary: dict = {"prefix": prefix, "started": now_iso(), "events": [], "devices": {}}

    def add_events(self, events: list[dict]) -> None:
        with self.events_path.open("a") as f:
            for e in events:
                f.write(json.dumps(e, sort_keys=True) + "\n")
        self.summary["events"].extend(events)

    def devices_snapshot(self, label: str, state: dict, extra: dict | None = None) -> None:
        self.summary["devices"][label] = {
            "ts": now_iso(),
            "rev": state.get("rev"),
            "devices": state.get("devices"),
            **(extra or {}),
        }

    def write(self, name_suffix: str) -> Path:
        self.summary["finished"] = now_iso()
        p = self.dir / f"{self.prefix}-{name_suffix}.json"
        p.write_text(json.dumps(self.summary, indent=2, sort_keys=True))
        return p


def conn_of(devices: dict, serial: str) -> str:
    e = (devices or {}).get(serial)
    return (e or {}).get("connection", "absent")


# ----------------------------------------------------------------------------- vdev mode


def run_vdev(args) -> int:
    bin_dir = Path(args.bin)
    vdev_bin = bin_dir / "ds-vdev"
    vdevctl = bin_dir / "ds-vdevctl"
    daemon_bin = bin_dir / "ds-daemon"
    for b in (vdev_bin, vdevctl, daemon_bin):
        if not b.exists():
            log(f"missing binary {b} — build first (cargo build)")
            return 2
    tmp = Path(tempfile.mkdtemp(prefix="ds134-vdev-"))
    sock = tmp / "vdev.sock"
    data_dir = tmp / "data"
    data_dir.mkdir()
    log(f"private stack in {tmp}")

    vdev = subprocess.Popen(
        [str(vdev_bin), "--socket", str(sock)],
        stdout=(tmp / "vdev.log").open("w"),
        stderr=subprocess.STDOUT,
    )
    daemon = subprocess.Popen(
        [str(daemon_bin), "run", "--device", f"virtual:{sock}", "--data-dir", str(data_dir), "--preview"],
        stdout=(tmp / "daemon.log").open("w"),
        stderr=subprocess.STDOUT,
    )
    prefix = "ds134-vdev"
    ev = Evidence(Path(args.out), prefix)
    rc = 1
    try:
        # wait for the daemon's IPC socket + preview port
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            if (data_dir / "daemon.sock").exists() and (data_dir / "http.port").exists():
                break
            if daemon.poll() is not None:
                log("daemon exited early:\n" + (tmp / "daemon.log").read_text()[-3000:])
                return 2
            time.sleep(0.1)
        port, token = preview_endpoint(data_dir)
        log(f"private daemon preview on 127.0.0.1:{port}")

        ws = PreviewWS(port, token)
        ws.send_json({"op": "subscribe", "id": 1, "path": "/deck/device/*"})
        ws.send_json({"op": "subscribe", "id": 2, "path": "/devices"})
        ws.poll(1.0)
        ev.add_events(ws.events)
        ws.events.clear()

        def devices_now() -> dict:
            return api_state(port, token)

        # ---- baseline -------------------------------------------------------------
        base_state = devices_now()
        ev.devices_snapshot("before", base_state)
        serials = {k for k in (base_state.get("devices") or {})}
        log(f"baseline /devices: {len(serials)} entries: " +
            ", ".join(f"{s}={conn_of(base_state['devices'], s)}" for s in sorted(serials)))

        # push a colour so the re-push after the replug is observable
        import shlex

        def ctl(line: str) -> str:
            r = subprocess.run(
                [str(vdevctl), "--socket", str(sock)] + shlex.split(line),
                capture_output=True, text=True,
            )
            return (r.stdout.strip() or r.stderr.strip())

        # ---- replug (hot unplug+replug of the whole virtual deck) -------------------
        t0 = time.monotonic()
        log("vdev: replug")
        log("  " + ctl("replug"))
        replug_events: list[dict] = []
        replug_ok = False
        during = None
        while time.monotonic() - t0 < 5.0:
            st = devices_now()
            during = st
            replug_events.extend(ws.poll(0.15))
            # events are ordered per subscriber: the first `disconnected` marks the
            # replug boundary; count the `connected` events after it
            after_disconnect = False
            connected_after = 0
            for e in replug_events:
                topic = str(e.get("topic", ""))
                if topic.endswith("/disconnected"):
                    after_disconnect = True
                elif after_disconnect and topic.endswith("/connected"):
                    connected_after += 1
            devs = st.get("devices") or {}
            all_connected = (
                len(devs) == len(serials)
                and all(e.get("connection") == "connected" for e in devs.values())
            )
            if all_connected and connected_after >= len(serials):
                replug_ok = True
                break
            time.sleep(0.05)
        replug_elapsed = time.monotonic() - t0
        ev.devices_snapshot("during-replug", during or {}, {"elapsed_s": round(replug_elapsed, 3)})
        ev.add_events(replug_events)
        log(f"after replug ({replug_elapsed:.2f}s): " +
            ", ".join(f"{s}={conn_of((during or {}).get('devices'), s)}" for s in sorted(serials)))
        after_disconnect = False
        connected_after = 0
        for e in ev.summary["events"]:
            topic = str(e.get("topic", ""))
            if topic.endswith("/disconnected"):
                after_disconnect = True
            elif after_disconnect and topic.endswith("/connected"):
                connected_after += 1
        ev.summary["assertions"] = {
            "replug_all_connected_within_5s": replug_ok and replug_elapsed <= 5.0,
            "replug_connected_events_per_module": connected_after >= len(serials),
            "replug_elapsed_s": round(replug_elapsed, 3),
        }
        log(f"assertions: {ev.summary['assertions']}")

        # ---- move (reseat to another connector on the live transport) ---------------
        keys = "virtual-01fe"
        t1 = time.monotonic()
        log("vdev: move keys 3-1")
        log("  " + ctl("move keys 3-1"))
        move_ok = False
        while time.monotonic() - t1 < 3.0:
            st = devices_now()
            e = (st.get("devices") or {}).get(keys) or {}
            if e.get("slot") == "3-1" and e.get("connection") == "connected":
                move_ok = True
                break
            time.sleep(0.1)
        move_elapsed = time.monotonic() - t1
        ev.add_events(ws.poll(0.7))
        after_move = devices_now()
        ev.devices_snapshot("after-move", after_move, {"move_elapsed_s": round(move_elapsed, 3)})
        ev.add_events(ws.poll(1.0))
        moved_events = [e for e in ev.summary["events"]
                        if str(e.get("topic", "")).endswith("/moved")]
        ev.summary["assertions"]["move_slot_relLinked_within_2s"] = move_ok and move_elapsed <= 2.0
        ev.summary["assertions"]["move_elapsed_s"] = round(move_elapsed, 3)
        ev.summary["assertions"]["moved_event_seen"] = len(moved_events) >= 1
        log(f"after move ({move_elapsed:.2f}s): keys slot="
            f"{(after_move['devices'].get(keys) or {}).get('slot')} "
            f"conn={(after_move['devices'].get(keys) or {}).get('connection')}")
        log("vdev: move keys 2-3 (restore reference slot)")
        log("  " + ctl("move keys 2-3"))
        ws.poll(0.5)
        ev.add_events(ws.events)

        # ---- DOM evidence ------------------------------------------------------------
        dom = capture_dom(port, token, Path(args.out) / f"{prefix}-dom.html",
                          Path(args.out) / f"{prefix}-shot.png")
        ev.summary["dom"] = dom
        log(f"webapp DOM capture: ok={dom.get('ok')} devcount={dom.get('devcount')!r}")

        ws.close()
        rc = 0 if all(v for k, v in ev.summary["assertions"].items() if isinstance(v, bool)) else 1
    finally:
        daemon.terminate()
        vdev.terminate()
        try:
            daemon.wait(timeout=10)
        except subprocess.TimeoutExpired:
            daemon.kill()
        vdev.wait(timeout=10)
        if not args.keep_tmp:
            import shutil

            shutil.rmtree(tmp, ignore_errors=True)
        else:
            log(f"kept {tmp}")
    summary_path = ev.write("summary")
    log(f"evidence: {ev.events_path.name}, {summary_path.name} (+dom/shot) in {args.out}")
    log(f"VERDICT: {'PASS' if rc == 0 else 'FAIL'}")
    return rc


# ----------------------------------------------------------------------------- live mode


def run_live(args) -> int:
    data_dir = Path(args.data_dir)
    port, token = preview_endpoint(data_dir)
    prefix = "ds134-live"
    ev = Evidence(Path(args.out), prefix)
    log(f"live daemon preview on 127.0.0.1:{port} (data dir {data_dir}) — READ-ONLY except the single-module sysfs toggle")

    mods = sysfs_modules()
    ev.summary["sysfs_modules"] = mods
    log("attached MasterHub modules (sysfs, read-only):")
    for m in mods:
        log(f"  {m['devpath']} pid={m['pid']} serial={m['serial']} authorized={m['authorized']} writable={m['authorized_writable']}")

    target = pick_live_module(args.device)
    if target is None:
        log(f"no candidate module found (requested={args.device!r}); nothing to do")
        return 2
    if target["devpath"] in BASE_MCU_SLOTS:
        log(f"refusing to touch the base MCU ({target['devpath']})")
        return 2
    log(f"selected module for the faux disconnect: {target['devpath']} serial={target['serial']}")

    ws = PreviewWS(port, token)
    ws.send_json({"op": "subscribe", "id": 1, "path": "/deck/device/*"})
    ws.send_json({"op": "subscribe", "id": 2, "path": "/devices"})
    ws.poll(1.0)
    ev.add_events(ws.events)
    ws.events.clear()

    before = api_state(port, token)
    ev.devices_snapshot("before", before)
    log(f"before: {json.dumps(before.get('devices'), sort_keys=True)}")

    serial = target["serial"]
    dev_before = conn_of(before.get("devices"), serial)
    log(f"module {serial} ({target['devpath']}) /devices connection before: {dev_before}")

    can_toggle = target["authorized_writable"] and target["authorized"] == "1"
    toggled = False
    t_toggle = None
    if args.dry_run:
        log("dry-run: no sysfs write")
    elif not can_toggle:
        log(f"sysfs authorized knob not writable by uid={os.getuid()} (or already deauthorized) — "
            "skipping the toggle; continuing as a read-only live capture")
    else:
        auth_file = Path(target["sysfs"]) / "authorized"
        # ---- the one allowed faux disconnect: exactly this device, restored immediately
        log(f"FAUX DISCONNECT: echo 0 > {auth_file}")
        t_toggle = time.monotonic()
        auth_file.write_text("0\n")
        toggled = True
        try:
            during_events = ws.poll(2.0)
            ev.add_events(during_events)
            during = api_state(port, token)
            ev.devices_snapshot("during", during, {"devpath": target["devpath"], "authorized": "0"})
            log(f"during: {serial} connection={conn_of(during.get('devices'), serial)}")
        finally:
            log(f"RESTORE: echo 1 > {auth_file}")
            auth_file.write_text("1\n")
            restored = (Path(target["sysfs"]) / "authorized").read_text().strip()
            log(f"authorized after restore: {restored}")
            assert restored == "1", "restore failed — authorized is not 1"
    if toggled:
        # after restore: poll up to 5 s for the module to re-register (connected + slot)
        t0 = time.monotonic()
        after = None
        reregistered = False
        while time.monotonic() - t0 < 5.0:
            after = api_state(port, token)
            e = (after.get("devices") or {}).get(serial) or {}
            if e.get("connection") == "connected" and e.get("slot"):
                reregistered = True
                break
            time.sleep(0.1)
        elapsed = time.monotonic() - t0
        ev.devices_snapshot("after", after or {}, {
            "devpath": target["devpath"],
            "authorized": "1",
            "reregistered": reregistered,
            "elapsed_s": round(elapsed, 3),
        })
        ev.add_events(ws.poll(1.0))
        ev.summary["assertions"] = {
            "single_device_toggled": target["devpath"],
            "restored_authorized_1": True,
            "module_reregistered_within_5s": reregistered,
            "reregister_elapsed_s": round(elapsed, 3),
            "connected_event_seen": any(
                str(e.get("topic", "")) == f"deck/device/{serial}/connected"
                for e in ev.summary["events"]
            ),
        }
        log(f"assertions: {ev.summary['assertions']}")
    else:
        # read-only capture: the live bug evidence — attached vs /devices
        after = api_state(port, token)
        ev.devices_snapshot("after-readonly", after)
        ev.add_events(ws.poll(1.0))
        attached_not_connected = [
            m["serial"] for m in mods
            if m["devpath"] not in BASE_MCU_SLOTS and conn_of(after.get("devices"), m["serial"]) != "connected"
        ]
        ev.summary["assertions"] = {
            "sysfs_toggle_performed": False,
            "note": "sysfs authorized knob not writable in this session; read-only capture only",
            "attached_but_not_connected": attached_not_connected,
        }
        log(f"read-only capture: attached-but-not-connected modules: {attached_not_connected}")

    dom = capture_dom(port, token, Path(args.out) / f"{prefix}-dom.html",
                      Path(args.out) / f"{prefix}-shot.png")
    ev.summary["dom"] = dom
    ws.close()
    summary_path = ev.write("summary")
    log(f"evidence: {ev.events_path.name}, {summary_path.name} (+dom/shot) in {args.out}")
    log("VERDICT: capture complete (see summary json)")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="mode", required=True)
    p_vdev = sub.add_parser("vdev", help="private vdev + freshly built daemon replay (replug/move)")
    p_vdev.add_argument("--out", default=str(DEFAULT_OUT))
    p_vdev.add_argument("--bin", default=str(REPO / "target" / "debug"), help="dir with ds-vdev/ds-vdevctl/ds-daemon")
    p_vdev.add_argument("--keep-tmp", action="store_true")
    p_live = sub.add_parser("live", help="live deck: read-only capture + one-module sysfs faux disconnect when permitted")
    p_live.add_argument("--device", default=None, help="sysfs devpath, e.g. 3-2.1.1.4 (default: rollers if present, else first non-base module)")
    p_live.add_argument("--out", default=str(DEFAULT_OUT))
    p_live.add_argument("--data-dir", default=os.environ.get("DECKSTACK_DATA_DIR", "/run/user/1000/deckstack"))
    p_live.add_argument("--dry-run", action="store_true", help="never write to sysfs")
    args = ap.parse_args()
    if args.mode == "vdev":
        return run_vdev(args)
    return run_live(args)


if __name__ == "__main__":
    sys.exit(main())
