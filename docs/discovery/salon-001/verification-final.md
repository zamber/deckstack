# DS-136 / SALON-003 final full-stack verification — hardware → daemon → /preview/ws → preview webapp → docs consumer

Date: 2026-11-28 (session ~21:15–21:56 CET). Verifier: Mistral Vibe (verification agent,
deckstack repo, branch main). Scope: **evidence + docs only** — everything committed here
is under `docs/discovery/salon-001/` (prefix `ds136-` / `final-`) plus three clarifying
sentences in `docs/contracts/placement.md` (DS-133, in scope per task 3). No code, no
hardware touch: no unplug, no sysfs writes, no tilt by the verifier — the owner's own
reseats/tilt were only observed read-only (`GET /preview/api/state`, `/preview/ws`
subscription in the page, kernel/daemon journal reads). The vdev demo was scripted via
`ds-vdevctl` and restored to reference slots at the end (verified, see §3).

## 0. Environment

- Live daemon (real deck, `hid:`): pid 1535765, restarted 21:17:19 by the watchdog,
  preview `http://127.0.0.1:37825/preview`, token from `ds-preview-link`. The webapp URL
  is always taken from `ds-preview-link` at run time (port is dynamic):
  `http://127.0.0.1:8080/?token=a3d87b28…e7769&port=37825`.
- Webapp: `clients/preview-web/` served at `http://127.0.0.1:8080/`, opened in headless
  chromium (playwright), viewport 1366×1000, `window.__nore = 1` armed after connect to
  prove no reload.
- vdev demo: socket `/tmp/ds121-demo/vdev.sock`, preview port 39955, token
  `dace7377…a7fa6`; control `target/debug/ds-vdevctl --socket … {slots,move,orientation,replug}`.
- Reference placements: `tools/placement_solver.py solve(devices, orientation,
  matrix=clients/preview-web/placement-matrix.json, connector_semantics=True)` (full
  58-entry matrix), mirroring the in-page JS solver.

## 1. Task 1 — LIVE WATCH (verdict: PASS)

Watcher polled `GET /preview/api/state` (Bearer token) + the open webapp DOM + an in-page
`WebSocket` wrapper logging every `/preview/ws` frame, ~6.7 samples/s for 420 s
(evidence: `ds136-live-timeline.json`, shots `ds136-live-*.png`).

**Live deck during the watch** (owner's "fun configuration"): base `1-4-4` connected;
knobs `4-4` connected; dial `1-2-3` connected; keys `2-2` and rollers `1-1-4`
disconnected (unplugged by the owner). The 21:17:17 reconnect burst itself is captured
retroactively from the journal (`ds136-live-burst-2117.txt`): kernel re-enumerated
knobs at `3-2.4.4` (slot `4-4`) and dial at `3-2.1.2.3` (slot `1-2-3`) at 21:17:17; the
watchdog restarted the daemon 21:17:17→21:17:19; the new daemon handshaken 3 modules at
21:17:21 and served `/devices` from rev 737618.

**Invariant over all 1480 samples: DOM == solver, 0 overlaps, no reload.**

| sample window | state (rev) | DOM deck | off-deck strip | verdict |
|---|---|---|---|---|
| t=0…128.8 s, flat | 752385→753483 | knobs 4-4 → (0,2) 2×2 r0 | `keys · 2-2 (disconnected)`, `dial · 1-2-3 (no matrix entry)`, `rollers · 1-1-4 (disconnected)` | match, no overlap |
| t=128.8…420 s, **vertical** | 753483→756409 | knobs 4-4 → **(2,0) 2×2 r90** (transpose of (0,2), rot bias 90) | same strip | match, no overlap |

- Every connected module in `/devices` appeared on the deck or in the strip on every
  sample; disconnected modules were never drawn, only listed with reason — within the
  ~0.15 s poll granularity, i.e. well under the 2 s budget (the webapp renders
  synchronously on the ws event; measured ws→DOM ≈ 1 ms in DS-129).
- **Tilt assertion (live)**: at t_rel=128.828 s the page received
  `deck/device/MHBS01AA461251603330/orientation {"orientation":"vertical"}` over
  `/preview/ws` (heartbeat ~2/s, topic events carry no rev — as documented) and the DOM
  flipped in the same poll: `#orientation` = "orientation: vertical (4×6)", slab
  "MasterHub base 4×6", knobs transposed (0,2,r0)→(2,0,r90). 554/554 vertical samples
  match `placement_solver.py` with the full matrix + connector semantics; 0 overlaps;
  `__nore` stayed 1 (no reload). Screenshot `ds136-live-dom-02.png` (vertical),
  `ds136-live-orient-horizontal-1.png` (flat at open), `ds136-live-final-3.png` (end).
- Harness note: the watcher's state-event signature tracked kind/slot/connection only,
  so the tilt shows up in `ws_events`/`dom_events`/`samples` (not as a `state_events`
  row); the evidence above is unaffected.

## 2. Task 2 — VDEV FUN CONFIG (verdict: PASS)

Scripted non-reference configuration (all matrix-covered slots), webapp against the vdev
(port 39955), asserting after every step: DOM == solver(full matrix, connector
semantics), no overlaps, off-deck strip exact, ws connected, no reload. Evidence:
`ds136-funconfig.json`, `ds136-fun-*.png`. Overall PASS (all steps + final
`ds-vdevctl slots` == reference).

| step | cmd | DOM placements (col,row,rot) | strip | checks |
|---|---|---|---|---|
| 00 baseline | restore ref slots | keys 2-3 (0,1,r0), faders 1-1-3 (4,0,r0) | dial/knobs/rollers (no fit) | PASS |
| fun config | keys→2-2, faders→2-3, dial→1-1-3, knobs→3-4, rollers→4-2 | keys (0,0) 4×3 r0, knobs 3-4 (4,0) 2×2 r0, rollers 4-2 (0,3) 4×1 r90, dial 1-1-3 (4,2) 2×2 r0 — **tiles the full 6×4 (24/24 cells)** | faders 2-3 (no fit) | PASS, DOM==solver, no overlap |
| remap (reconnect remap) | knobs→4-4, rollers→1-1-4 | keys (0,0), dial (4,2), rollers 1-1-4 (0,3) r90 | faders (no fit), knobs 4-4 (no fit) | PASS each move, state published before DOM accepted |
| orientation vertical | `ds-vdevctl orientation vertical` | keys (0,0) r0, dial 1-1-3 **(2,4) r90** | faders, knobs, rollers (no fit) | PASS: label "vertical (4×6)", slab "MasterHub base 4×6", `vertical == transpose(horizontal)` true, DOM==solver, no overlap, no reload |
| back to flat + restore | `orientation horizontal`, restore moves | baseline again | baseline strip | PASS; final `slots` == reference (base 1-4-4, keys 2-3, faders 1-1-3, knobs 1-2-3, rollers 3-3, dial 1-3-4) |

Note: the first run used `orientation vert`, which the vdev rejects ("unknown
orientation 'vert'" — see residual issues); that run's vertical step was a no-op and was
discarded. The committed `ds136-funconfig.json` is from the corrected run, whose
`03a`/`04a` guards assert the orientation actually reached `/preview/api/state` before
the DOM assertions.

## 3. Task 3 — DOCS WALKTHROUGH (verdict: PASS, 3 small doc gaps fixed)

A minimal deck-map renderer (~120 lines incl. comments, Python stdlib) was written from
`docs/contracts/placement.md` **alone** — no `app.js`, no `placement_solver.py` — then run
against the vdev `/preview/api/state` and diffed against the live webapp DOM for the same
config. Evidence: `ds136-docs-walkthrough.json`, `ds136-docs-*.png`.

| scenario | orientation | DOM == docs-renderer |
|---|---|---|
| ref slots | horizontal | MATCH (placements + strip identical) |
| fun config | horizontal | MATCH |
| fun config | vertical | MATCH (incl. transposed cells + rot bias) |
| remap config | horizontal | MATCH |

Cross-check: the docs-renderer also matched `tools/placement_solver.py` on **2000 random
configs** (1–5 modules, both orientations, 0 mismatches).

**Doc gaps found and fixed in `docs/contracts/placement.md`** (small, in scope):

1. §4 cross-position rule: it was ambiguous whether the corner-indicator rule applies to
   all connectors. First docs-only implementation placed corner-seated modules wrong
   (keys@2-2 → (−3,−2) instead of (0,0)). Clarified: deck-corner connectors are
   unambiguous (outward corner = deck corner, footprint extends inward); the indicator
   rule only disambiguates edge-middle connectors.
2. §4 duplicate slot: clarified that a slot counts as taken only when another module was
   actually placed on it (an unplaced module does not reserve its connector) — the
   docs-only renderer initially reserved slots of failed modules and diverged on
   duplicate-slot inputs (18/400 random configs).
3. §8 ranking: clarified that "connector-nearest-center" is measured on the candidate
   footprint's on-base corner nearest the deck center.

## 4. Residual issues (reported, not fixed — outside evidence/docs scope)

1. **The running deployed daemon predates the DS-134 fix.** The 21:17:17 live re-attach
   (knobs→4-4, dial→1-2-3) was only registered after the `deckstack-watchdog` restarted
   the daemon (21:17:17→21:17:21, ~4 s including restart), not via the ≤2 s rescan. The
   fix is committed (d6b1821) in the repo build; the running binary is
   `/home/catwars/Applications/deckstack-0.1.0/bin/ds-daemon`. Live re-verification of
   ≤2 s re-registration needs the deployed fix.
2. **Watchdog restarts drop `/preview/ws` clients**: any daemon restart (watchdog on
   sustained disconnect) forces webapp reconnects. By design, but consumers should
   auto-reconnect (the webapp does).
3. **Log spam while a module is unplugged**: ~7/s `push /controls/panel/image failed:
   module keys not connected` plus `led push … (counted, dropped)` errors in the journal
   since keys was unplugged (~19:58). Cosmetic, but noisy.
4. **`dial@1-2-3` has no matrix entry**: the owner's current dial seating (connector
   `1-2-3`) is not among the 58 matrix entries, so the dial renders in the off-deck strip
   ("no matrix entry") — correct behavior, but the matrix lacks that seating (the dial
   sweep logged only the ref row; see README "Not placed confidently").
5. **`ds-vdevctl --help` says `orientation <horiz|vert>` but those values are rejected**
   ("unknown orientation 'vert'"); accepted values are `horizontal`/`vertical` (also
   `flat`/`upright`). Help text in `bins/ds-vdevctl/src/main.rs` is misleading (code —
   out of this commit's scope).
6. **Harness note**: `clients/preview-web/tests/e2e_vdev.py expected_from_state` feeds
   disconnected devices into `ps.solve`, so a disconnected module can occupy cells and
   flip a connected module's expectation to "no fit" (did not fire in DS-129/136 runs;
   the live watch initially hit this and was fixed to solve connected devices only).
7. Known from DS-129 (unchanged): `tools/placement_solver.py` backtracking is inert
   (closure over the greedy occupied set); vdev serves no `dial` frame; cmd→DOM latency
   on moves is daemon-rescan-bound (~1 s).

## 5. Evidence files (all under `docs/discovery/salon-001/`)

- `ds136-live-timeline.json` — curated live watch: state/ws/dom events, thinned samples
  (1480 total), latency table, summary (all-match, 0 overlaps, tilt flip).
- `ds136-live-burst-2117.txt` — journal excerpt of the 21:17:17 hardware burst + watchdog
  restart + new daemon handshake.
- `ds136-live-orient-horizontal-1.png`, `ds136-live-dom-02.png` (vertical flip),
  `ds136-live-final-3.png` — webapp screenshots.
- `ds136-funconfig.json`, `ds136-fun-00…05-*.png` — vdev fun-config run (fun config,
  remap, vertical transpose, restore).
- `ds136-docs-walkthrough.json`, `ds136-docs-{ref,fun,remap}-*.png` — docs-only
  renderer vs webapp DOM diffs.
- `docs/contracts/placement.md` — the three clarifications from §3 above.

## 6. Commands run (selection)

```
ds-preview-link                                              # -> http://127.0.0.1:8080/?token=…&port=37825
curl -s -H "Authorization: Bearer $(cat /run/user/1000/deckstack/token)" \
  http://127.0.0.1:37825/preview/api/state                    # polled ~6.7/s during the watch
# playwright: open the ds-preview-link URL, __nore=1, WebSocket wrapper (__wsLog),
#   DOM snapshot (g.module transforms, strip, #orientation, #rev), per-sample
#   DOM == placement_solver(full matrix, connector_semantics=True) assertion
target/debug/ds-vdevctl --socket /tmp/ds121-demo/vdev.sock slots|move <kind> <slot>|orientation vertical|horizontal
curl -s -H "Authorization: Bearer dace7377…a7fa6" http://127.0.0.1:39955/preview/api/state
journalctl -k --since 21:16:30 --until 21:18:30               # kernel USB burst
journalctl --since 21:16:50 --until 21:18:30 | grep ds-daemon # watchdog restart + handshake
# docs walkthrough: minimal renderer from docs/contracts/placement.md alone, diffed vs DOM
```
