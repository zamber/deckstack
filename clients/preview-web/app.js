// DS-121 — static preview webapp: deck map (module position/orientation) +
// plugin action mappings, consuming the daemon's read-only /preview surface
// (docs/contracts/preview.md). Vanilla JS + SVG, no dependencies, no build step.
// Read-only: this app only ever uses GET endpoints and the WS read ops
// (ping/get/subscribe/unsubscribe).
(function () {
  "use strict";

  var SVGNS = "http://www.w3.org/2000/svg";
  var CONNECTORS = 26; // any module fits any of the 26 base connectors

  var q = new URLSearchParams(location.search);
  var cfg = window.PREVIEW_WEB_CONFIG || {};
  var port = parseInt(q.get("port") || cfg.port, 10);
  var token = q.get("token") || cfg.token || "";

  var state = { rev: null, controls: {}, bindings: [], plugins: {}, devices: {} };
  var actions = null;
  var ws = null;
  var selection = null; // {type:"control",path} | {type:"device",serial}
  var renderPending = false; // a batched render is scheduled (rAF, with a timer fallback)
  var renderRaf = null, renderFallback = null;
  // DS-131 latency probe: ws event times are collected here and stamped with the
  // DOM/paint time of the render they caused (window.__latLog, read by the
  // ds131_perf.py harness; absent = zero overhead).
  var pendingEventTimes = [];

  // DS-148: load-timing marks — performance.mark entries plus the in-page
  // window.__marks readout (ms since time origin), logged to the console once
  // the first streamed frame lands. Time-to-first-paint comes from a buffered
  // paint observer (first-paint / first-contentful-paint).
  var marks = (window.__marks = {});
  function mark(name) {
    var t = Math.round(performance.now() * 10) / 10;
    try { performance.mark("ds148:" + name); } catch (e) { /* older engines */ }
    marks[name] = t;
    return t;
  }
  mark("app-exec");
  try {
    new PerformanceObserver(function (list) {
      list.getEntries().forEach(function (e) { mark("paint:" + e.name); });
    }).observe({ type: "paint", buffered: true });
  } catch (e) { /* no paint timing API */ }
  var marksLogged = false;
  function logMarks() {
    if (marksLogged) { return; }
    marksLogged = true;
    console.log("[ds148:marks] " + JSON.stringify(window.__marks));
  }

  // DS-148: start the placement-matrix fetch before anything else (it is also
  // preloaded from index.html) — it never blocks rendering: the deck simply
  // renders unplaced until the matrix lands, then re-renders.
  fetch("placement-matrix.json").then(function (r) { return r.json(); }).then(function (j) {
    MATRIX = j || {};
    mark("matrix");
    renderSoon();
  }).catch(function () { /* deck renders with every module unplaced */ });

  function apiBase() { return "http://127.0.0.1:" + port; }

  function setConn(up, note) {
    var c = document.getElementById("conn");
    c.textContent = up ? "connected" : (note || "not connected");
    c.className = "conn " + (up ? "conn-up" : "conn-down");
  }

  // DS-148: rev + last-event age, so staleness is visible at a glance. Refreshed
  // by renderAll and by a 500 ms ticker (events can stop without any render).
  var lastEventAt = null;
  function setRev() {
    var el = document.getElementById("rev");
    if (!el) { return; }
    var age = lastEventAt === null ? null : (performance.now() - lastEventAt) / 1000;
    el.textContent = (state.rev === null ? "rev —" : "rev " + state.rev) + " · ws" +
      (age === null ? " · no events yet" : " · last event " + age.toFixed(1) + "s ago");
    el.title = "rev " + state.rev + " · ws last event " +
      (age === null ? "never" : age.toFixed(2) + "s ago") +
      (window.__marks ? " · marks " + JSON.stringify(window.__marks) : "");
  }
  setInterval(setRev, 500);

  // DS-148: loading overlay in the deck pane — "connecting to daemon…" until
  // preview.hello, "waiting for state…" until the first preview.snapshot, then
  // it fades out. While the WS is down before the first snapshot it stays up
  // with an error note instead.
  var snapshotSeen = false;
  function overlaySet(text) {
    var o = document.getElementById("deck-overlay");
    var t = document.getElementById("deck-overlay-text");
    if (o) { o.classList.remove("hidden"); o.classList.remove("fade"); }
    if (t) { t.textContent = text; }
  }
  function overlayHide() {
    var o = document.getElementById("deck-overlay");
    if (!o || o.classList.contains("hidden")) { return; }
    o.classList.add("fade");
    setTimeout(function () { o.classList.add("hidden"); }, 500);
  }

  function setPath(obj, path, value) {
    var segs = path.split("/").filter(Boolean);
    var o = obj;
    for (var i = 0; i < segs.length - 1; i++) {
      if (typeof o[segs[i]] !== "object" || o[segs[i]] === null) { o[segs[i]] = {}; }
      o = o[segs[i]];
    }
    o[segs[segs.length - 1]] = value;
  }

  // DS-144: map a deck/control/<control>/{led,backlight} topic to its state path and
  // store the payload there (docs/contracts/actions.md §1 aspect table).
  function applyAspectTopic(topic, payload) {
    var s = segs(topic); // '/' and '.' both split
    if (s.length < 4 || s[0] !== "deck" || s[1] !== "control") { return; }
    var aspect = s[s.length - 1];
    var controlSegs = s.slice(2, s.length - 1); // e.g. ["knobs","0"] or ["base"] or ["dial"]
    if (aspect === "led" && payload && payload.led !== undefined) {
      setPath(state, "/controls/" + controlSegs.join("/") + "/led", payload.led);
    } else if (aspect === "backlight" && payload && payload.brightness !== undefined) {
      var p = "/controls/" + controlSegs.join("/") + "/brightness";
      if (controlSegs[0] === "dial") { p = "/controls/dial/brightness"; }
      setPath(state, p, payload.brightness);
    }
  }

  function openWs() {
    var url = "ws://127.0.0.1:" + port + "/preview/ws?token=" + encodeURIComponent(token);
    ws = new WebSocket(url);
    ws.onopen = function () {
      mark("ws-open");
      ["/controls", "/devices", "/bindings", "/plugins", "/deck", "/app"].forEach(function (p, i) {
        ws.send(JSON.stringify({ id: i + 1, op: "subscribe", path: p }));
      });
    };
    ws.onmessage = function (m) {
      var msg;
      try { msg = JSON.parse(m.data); } catch (e) { return; }
      lastEventAt = performance.now();
      window.__lastEventAt = lastEventAt;
      if (msg.op === "preview.hello") {
        setConn(true);
        mark("hello");
        if (window.__helloAt === undefined) { window.__helloAt = performance.now(); }
        overlaySet("waiting for state…");
        startFramePolling(); // DS-126: the frame stream starts on hello, before/without the snapshot
        return;
      }
      if (msg.op === "preview.snapshot") {
        state = msg.state || state;
        actions = msg.actions || actions;
        setConn(true);
        snapshotSeen = true;
        mark("snapshot");
        overlayHide();
        setTimeout(logMarks, 2500); // frames may never arrive; still log what we have
        syncDevicesBadge(false);
        renderAll();
        startFramePolling();
        return;
      }
      if (msg.op === "preview.frame") { handleFrame(msg); return; }
      if (msg.op === "event") { if (window.WSDEBUG) { console.log("ws event", msg.path, JSON.stringify(msg.value)); }
        pendingEventTimes.push(performance.now());
        if (msg.path && Object.prototype.hasOwnProperty.call(msg, "value")) {
          setPath(state, msg.path, msg.value);
        }
        // DS-144: deck/control/<control>/{led,backlight} aspect topic events mirror the
        // same change into state (the /controls state event carries it too; applying both
        // is idempotent), so a consumer subscribed to /deck alone still updates.
        if (msg.topic && msg.payload) { applyAspectTopic(msg.topic, msg.payload); }
        // DS-156: deck/device/<serial>/placement (DS-149) topic events mirror the
        // daemon-solved placement into /devices so the map re-renders from them too
        // (the /devices state event carries the same fields; both are idempotent).
        // The "/deck" prefix subscription from onopen already covers the topic.
        if (msg.topic && msg.topic.indexOf("deck/device/") === 0 && msg.payload) {
          var ts = segs(msg.topic); // [deck, device, <serial>, <event>]
          if (ts.length >= 4 && ts[3] === "placement") {
            var sn = ts[2];
            if (!state.devices) { state.devices = {}; }
            var dv = state.devices[sn] || (state.devices[sn] = {});
            if (msg.payload.kind !== undefined) { dv.kind = msg.payload.kind; }
            if (msg.payload.slot !== undefined) { dv.slot = msg.payload.slot; }
            if (Object.prototype.hasOwnProperty.call(msg.payload, "placement")) {
              dv.placement = msg.payload.placement;
            }
            if (Object.prototype.hasOwnProperty.call(msg.payload, "reason")) {
              dv.placement_reason = msg.payload.reason;
            }
            onDevicesEvent();
            return;
          }
        }
        if (typeof msg.rev === "number") { state.rev = msg.rev; }
        if (msg.path && msg.path.indexOf("/devices") === 0) { onDevicesEvent(); return; }
        renderSoon();
        return;
      }
      if (msg.op === "error") { setConn(false, "error: " + (msg.error && msg.error.code)); }
    };
    ws.onclose = function () {
      setConn(false, "disconnected — retrying");
      if (!snapshotSeen) { overlaySet("connection failed — retrying…"); }
      setTimeout(function () { if (port && token) { openWs(); } }, 3000);
    };
    ws.onerror = function () {
      setConn(false, "connection failed");
      if (!snapshotSeen) { overlaySet("connection failed — retrying…"); }
    };
  }

  function connect() {
    if (!port || !token) {
      document.getElementById("connect-panel").classList.remove("hidden");
      overlaySet("not connected — enter port & token above");
      return;
    }
    document.getElementById("connect-panel").classList.add("hidden");
    // WS-only transport: the daemon's /preview sends hello + snapshot (state and
    // action-metadata) over the websocket, and websockets are not subject to CORS,
    // so this works from any static origin (no fetch, no preflight, no 401/CORS).
    openWs();
  }

  // ---- topic grammar (docs/contracts/actions.md §2): '/' and '.' both split
  // segments; a pattern is a segment-wise prefix of the topic, '*' = one segment.
  function segs(t) { return t.split(/[./]/).filter(Boolean); }
  function matchPattern(pSegs, tSegs) {
    if (pSegs.length > tSegs.length) { return false; }
    for (var i = 0; i < pSegs.length; i++) {
      if (pSegs[i] !== "*" && pSegs[i] !== tSegs[i]) { return false; }
    }
    return true;
  }
  function controlHasBinding(controlTopics, pattern) {
    var p = segs(pattern);
    return controlTopics.some(function (t) {
      var s = segs(t);
      return matchPattern(p, s) || matchPattern(s, p);
    });
  }

  function svgEl(tag, attrs, parent) {
    var e = document.createElementNS(SVGNS, tag);
    if (attrs) { Object.keys(attrs).forEach(function (k) { e.setAttribute(k, attrs[k]); }); }
    if (parent) { parent.appendChild(e); }
    return e;
  }
  function svgText(parent, x, y, str, cls) {
    var t = svgEl("text", { x: x, y: y, "class": cls || "" }, parent);
    t.textContent = str;
    return t;
  }

  // ---- deck map --------------------------------------------------------------
  // Placement is never read from the hardware's (unreliable) rotation readout.
  // DS-156: when the daemon solves placement (DS-149), /devices[].placement is
  // used directly (grid/base/rot already transposed by the daemon); modules
  // without a daemon placement fall back to the local DS-122 matrix solver
  // (placement-matrix.json + DS-123 solver below), marked "solved locally".
  // The matrix maps each (kind, slot) to its connector cell + absolute rotation
  // on the flat 6x4 grid. Cross-position rule: the connector cell is the module
  // corner nearest the deck center (the corner indicator sits diagonally across
  // from the connector). Modules may overhang the edge but keep >= 1 cell on base.
  var MATRIX = {};
  // module footprint in flat-grid cells [w,h] at rotation 0 (owner-measured)
  var FOOTPRINT = { keys: [4,3], faders: [2,4], knobs: [2,2], rollers: [1,4], dial: [2,2] };
  var SQUARE_KINDS = { knobs: true, dial: true };
  var FLAT_COLS = 6, FLAT_ROWS = 4;

  // led state is an object {mode,color,brightness}; use its color for fills
  function ledColor(c) {
    if (!c) { return null; }
    if (typeof c === "string") { return c; }
    return c.color || null;
  }

  // DS-144: effective LED visibility — mode "off" / brightness 0 means dark,
  // otherwise opacity scales with brightness (0-100).
  function ledOpacity(led) {
    if (!led || typeof led !== "object") { return 0; }
    var b = typeof led.brightness === "number" ? led.brightness : 100;
    if (led.mode === "off" || b <= 0) { return 0; }
    return Math.min(1, 0.25 + 0.75 * (b / 100));
  }
  // stroke/fill for an led value: the color, or the rainbow gradient in rainbow mode
  function ledPaint(led) {
    if (!led || typeof led !== "object") { return null; }
    if (led.mode === "rainbow") { return "url(#ds-rainbow)"; }
    return led.color || null;
  }
  function ledOn(led) { return ledOpacity(led) > 0; }
  // module-wide keys backlight: the per-key brightness is one device-wide report,
  // so the max across keys is the visible value
  function keysBacklight(c) {
    var ks = (c && c.keys) || {};
    var m = 0;
    Object.keys(ks).forEach(function (k) {
      var b = ks[k] && typeof ks[k].brightness === "number" ? ks[k].brightness : 0;
      if (b > m) { m = b; }
    });
    return m;
  }

  function rotSize(fp, rot) {
    return (rot % 180 === 90) ? [fp[1], fp[0]] : [fp[0], fp[1]];
  }

  // Top-left cell of a module whose connector cell is (cc,cr) at rotation rot.
  // The connector cell is the module's OUTWARD corner (the deck-edge corner);
  // the module extends inward onto the grid. A connector on a grid CORNER cell
  // (a perimeter corner) is unambiguous: the footprint's deck corner sits at the
  // cell. Edge-middle connectors (on a perimeter edge but not at a corner, e.g.
  // (3,0)/(3,3) on the 6x4 grid) are ambiguous between the edge's two corners —
  // the DS-143 cross-position rule picks: the corner indicator at rot 0 is TL
  // for keys, TR for the others, and at rotation rot it sits at
  // rotCorner(I0, rot); if placing that indicator corner at the cell keeps >= 1
  // footprint cell on the base it is used, otherwise the edge candidate keeping
  // the most cells on the base wins.
  var I0 = { keys: "TL", knobs: "TR", faders: "TR", rollers: "TR", dial: "TR" };
  var CCW = { TL: "BL", BL: "BR", BR: "TR", TR: "TL" }; // corner cycle under +90 deg CCW
  var CIDX = { TL: 0, TR: 1, BR: 2, BL: 3 };
  function rotCorner(c, rot) { for (var i = 0; i < rot / 90; i++) { c = CCW[c]; } return c; }
  function topLeftOf(kind, fp, cc, cr, rot, cols, rows) {
    var rs = rotSize(fp, rot);
    var corners = [[0, 0], [rs[0] - 1, 0], [rs[0] - 1, rs[1] - 1], [0, rs[1] - 1]]; // TL,TR,BR,BL
    var onLeft = cc <= 0, onRight = cc >= cols - 1, onTop = cr <= 0, onBottom = cr >= rows - 1;
    var idx;
    if (onTop && onLeft) { idx = 0; }
    else if (onTop && onRight) { idx = 1; }
    else if (onBottom && onRight) { idx = 2; }
    else if (onBottom && onLeft) { idx = 3; }
    else {
      var cands = onTop ? [0, 1] : onBottom ? [2, 3] : onLeft ? [0, 3] : [1, 2];
      function onBase(i) {
        var off = corners[i], c0 = cc - off[0], r0 = cr - off[1], n = 0;
        for (var x = 0; x < rs[0]; x++) for (var y = 0; y < rs[1]; y++)
          if (c0 + x >= 0 && c0 + x < cols && r0 + y >= 0 && r0 + y < rows) { n++; }
        return n;
      }
      var idxInd = CIDX[rotCorner(I0[kind] || "TR", rot)];
      if (onBase(idxInd) > 0) { idx = idxInd; }
      else {
        idx = cands[0];
        for (var ci = 1; ci < cands.length; ci++) { if (onBase(cands[ci]) > onBase(idx)) { idx = cands[ci]; } }
      }
    }
    return { col: cc - corners[idx][0], row: cr - corners[idx][1], w: rs[0], h: rs[1] };
  }

  function baseOrientation() {
    var devs = state.devices || {};
    for (var k in devs) { if (/base$/.test(devs[k].kind || "") && devs[k].orientation) { return devs[k].orientation; } }
    return "horizontal";
  }

  function cellsOverlap(used, col, row, w, h) {
    for (var r = row; r < row + h; r++)
      for (var c = col; c < col + w; c++)
        if (used[r + "," + c]) { return true; }
    return false;
  }
  function markCells(used, col, row, w, h) {
    for (var r = row; r < row + h; r++)
      for (var c = col; c < col + w; c++) { used[r + "," + c] = true; }
  }
  function onBaseCells(col, row, w, h, cols, rows) {
    var n = 0;
    for (var r = row; r < row + h; r++)
      for (var c = col; c < col + w; c++)
        if (c >= 0 && c < cols && r >= 0 && r < rows) { n++; }
    return n;
  }

  // DS-123 solver: deduce {col,row,w,h,rot} per connected module, or unplaced.
  // Largest footprint first (keys shrinks the solution space most); candidates
  // from the matrix entry (all rotations for square 2x2 modules, which may rotate
  // in place); the vertical base keeps the logical grid at 4x6 and the vertical
  // render is the facing view rotated 90 deg CCW (camera-verified DS-137), so the
  // connector cell maps (col,row)->(row,FLAT_COLS-1-col) and rot shifts +90;
  // survivors ranked by orientation bias, then connector-nearest-center, then
  // (col,row,rot).
  function mapCell(col, row, vertical) {
    return vertical ? { col: row, row: FLAT_COLS - 1 - col } : { col: col, row: row };
  }
  function mapRot(rot, vertical) { return vertical ? (rot + 90) % 360 : rot; }
  // DS-156: normalize a daemon placement_reason (DS-149) into the same short
  // vocabulary the local solver uses, so the off-deck strip reads the same on
  // both daemon generations.
  function classifyReason(d, fallback) {
    if (d.connection === "disconnected") { return "disconnected"; }
    var r = d.placement_reason || "";
    if (r.indexOf("no matrix entry") >= 0) { return "no matrix entry"; }
    if (r) { return "no fit"; }
    return fallback || "unplaced";
  }
  // DS-156: consume the daemon-solved placement (DS-149) when the /devices entry
  // carries one: placement {col,row,rot,grid{cols,rows},base} is already
  // transposed for a vertical base and rot is CCW-positive (SVG rotate(-rot)),
  // so it is used as-is. Modules with placement === null or with no placement
  // field at all (old daemon without DS-149) fall back to the embedded-matrix
  // solver below and are marked local:true ("solved locally" tooltip).
  // The daemon-placed modules are laid down first and occupy their cells, so the
  // fallback solver never overlaps them.
  function solvePlacement(devs, orientation) {
    var vertical = orientation === "vertical";
    var cols = vertical ? FLAT_ROWS : FLAT_COLS, rows = vertical ? FLAT_COLS : FLAT_ROWS;
    var mods = Object.keys(devs).map(function (s) { return { serial: s, d: devs[s] || {} }; })
      .filter(function (m) { return !/base$/.test(m.d.kind || ""); });
    var used = {}, out = [], rest = [];
    mods.forEach(function (m) {
      var d = m.d, pl = d.placement;
      if (d.connection === "disconnected") {
        out.push({ serial: m.serial, d: d, unplaced: "disconnected", local: false });
        return;
      }
      if (pl && typeof pl === "object" && typeof pl.col === "number" &&
          typeof pl.row === "number" && typeof pl.rot === "number") {
        // daemon placement: use directly; the grid fields carry the base shape
        if (pl.grid && typeof pl.grid.cols === "number" && typeof pl.grid.rows === "number") {
          cols = pl.grid.cols; rows = pl.grid.rows;
        }
        var fp0 = FOOTPRINT[d.kind] || [2, 1];
        var rs = rotSize(fp0, pl.rot);
        var p = { serial: m.serial, d: d, col: pl.col, row: pl.row, w: rs[0], h: rs[1], rot: pl.rot, local: false };
        markCells(used, p.col, p.row, p.w, p.h);
        out.push(p);
      } else {
        rest.push(m); // no daemon placement: local solver below
      }
    });
    // fallback for the rest: DS-123 solver over the embedded matrix (old daemons,
    // or a null placement) — largest footprint first, matrix candidates, vertical
    // transpose via mapCell/mapRot, ranked by orientation bias, then
    // connector-nearest-center, then (col,row,rot).
    rest.sort(function (a, b) {
      var fa = FOOTPRINT[a.d.kind] || [2, 1], fb = FOOTPRINT[b.d.kind] || [2, 1];
      return (fb[0] * fb[1] - fa[0] * fa[1]) || ((a.d.kind + "@" + a.d.slot) < (b.d.kind + "@" + b.d.slot) ? -1 : 1);
    });
    var cx = (cols - 1) / 2, cy = (rows - 1) / 2;
    rest.forEach(function (m) {
      var d = m.d;
      var fp = FOOTPRINT[d.kind] || [2, 1];
      var entry = MATRIX[d.kind + "@" + (d.slot || "")];
      if (!entry) {
        out.push({ serial: m.serial, d: d, unplaced: classifyReason(d, "no matrix entry"), local: false });
        return;
      }
      var entryRots = entry.rotations || [entry.rot || 0];
      var baseRots = SQUARE_KINDS[d.kind] ? [0, 90, 180, 270] : entryRots;
      var cands = [];
      baseRots.forEach(function (r0) {
        var rot = mapRot(r0, vertical);
        var mc = mapCell(entry.col, entry.row, vertical);
        var cc = mc.col, cr = mc.row;
        var tl = topLeftOf(d.kind, fp, cc, cr, rot, cols, rows);
        if (onBaseCells(tl.col, tl.row, tl.w, tl.h, cols, rows) < 1) { return; }
        if (cellsOverlap(used, tl.col, tl.row, tl.w, tl.h)) { return; }
        var bias = vertical ? (rot % 180 === 90 ? 0 : 1) : (rot % 180 === 0 ? 0 : 1);
        var dcx = Math.abs(cc - cx), dcy = Math.abs(cr - cy);
        // DS-143: the matrix-listed rotation is the physical anchor — prefer it
        // among in-place candidates (square 2x2 modules expand all four)
        var pref = entryRots.indexOf(r0) >= 0 ? 0 : 1;
        cands.push({ col: tl.col, row: tl.row, w: tl.w, h: tl.h, rot: rot, bias: bias, pref: pref, cd: dcx + dcy });
      });
      if (!cands.length) {
        out.push({ serial: m.serial, d: d, unplaced: classifyReason(d, "connector taken / no fit"), local: false });
        return;
      }
      cands.sort(function (a, b) {
        return (a.pref - b.pref) || (a.bias - b.bias) || (a.cd - b.cd) || (a.col - b.col) || (a.row - b.row) || (a.rot - b.rot);
      });
      var p = cands[0];
      markCells(used, p.col, p.row, p.w, p.h);
      out.push({ serial: m.serial, d: d, col: p.col, row: p.row, w: p.w, h: p.h, rot: p.rot, local: true });
    });
    return out;
  }
  // DS-156: the slab grid dims come from the daemon placement's grid fields when
  // present (they already encode horizontal 6x4 / vertical 4x6), else from the
  // base orientation as before.
  function gridDims(devs, vertical) {
    for (var s in devs) {
      var p = (devs[s] || {}).placement;
      if (p && p.grid && typeof p.grid.cols === "number" && typeof p.grid.rows === "number") {
        return { cols: p.grid.cols, rows: p.grid.rows };
      }
    }
    return { cols: vertical ? FLAT_ROWS : FLAT_COLS, rows: vertical ? FLAT_COLS : FLAT_ROWS };
  }

  // DS-131: the deck SVG is rebuilt only when something it draws changed —
  // the device set (placement), the base orientation, the drawn control values
  // (faders/knobs/dial/rollers + their leds) or the placement matrix. Anything
  // else (panel images, bindings, plugin metadata, unrelated controls) skips
  // the whole rebuild, which is what forced a re-layout per event before.
  // DS-144: the base LED and the keys backlight are drawn on the slab/keys
  // module, so they join the signature too (key IMAGES still stay out — they
  // arrive on the frame plane, not as state).
  var lastDeckSig = null;
  function deckSignature() {
    var c = state.controls || {};
    return devicesSignature() + "|" + baseOrientation() + "|" + Object.keys(MATRIX).length +
      "|" + JSON.stringify([c.faders, c.knobs, c.dial, c.rollers]) +
      "|base=" + JSON.stringify(c.base || null) +
      "|keysbl=" + keysBacklight(c);
  }

  // DS-148: per-module render signature — a module's g is re-drawn only when
  // its own inputs change (placement, connection, or the control state its
  // kind draws), so e.g. a knob turn no longer re-creates every module element
  // (the old full-SVG rebuild flashed on some renders and on alt-tab).
  function moduleSignature(p) {
    var c = state.controls || {};
    var drawn =
      p.d.kind === "keys" ? keysBacklight(c) :
      p.d.kind === "dial" ? (c.dial || null) :
      p.d.kind === "knobs" ? (c.knobs || null) :
      p.d.kind === "faders" ? (c.faders || null) :
      p.d.kind === "rollers" ? (c.rollers || null) : null;
    return p.col + "," + p.row + "," + p.w + "," + p.h + "," + p.rot + "|" +
      p.d.kind + "@" + (p.d.slot || "?") + ":" + (p.d.connection || "?") + "|" +
      "loc=" + (p.local ? 1 : 0) + "|" +
      JSON.stringify(drawn);
  }

  var lastSlabSig = null, lastPlaceSig = null;
  var modSigs = {}; // serial -> moduleSignature of the currently attached group

  function renderDeck() {
    var sig = deckSignature();
    if (sig === lastDeckSig) { return; }
    lastDeckSig = sig;
    var svg = document.getElementById("deck");
    var orientation = baseOrientation();
    var vertical = orientation === "vertical";
    document.getElementById("orientation").textContent =
      "orientation: " + (vertical ? "vertical (4×6)" : "flat (6×4)");
    var CELL = 96, GAP = 8, U = CELL + GAP;
    // DS-156: slab dims come from the daemon placement's grid fields when present
    var gd = gridDims(state.devices || {}, vertical);
    var cols = gd.cols, rows = gd.rows;
    var M = 4; // margin cells around the slab for overhanging modules
    var W = (cols + 2 * M) * U + GAP, H = (rows + 2 * M) * U + GAP;
    var OX = M * U + GAP, OY = M * U + GAP;

    var occupied = {};
    var placed = solvePlacement(state.devices || {}, orientation);
    var offDeck = [];
    placed.forEach(function (p) {
      if (p.unplaced) { offDeck.push(p); return; }
      var e = MATRIX[p.d.kind + "@" + (p.d.slot || "")];
      if (e && typeof e.col === "number" && typeof e.row === "number") {
        var mc = mapCell(e.col, e.row, vertical);
        occupied[mc.col + "," + mc.row] = true;
      }
    });
    var connCells = {};
    Object.keys(MATRIX).forEach(function (k) {
      var e = MATRIX[k];
      if (!e || typeof e.col !== "number" || typeof e.row !== "number") { return; }
      var mc = mapCell(e.col, e.row, vertical);
      connCells[mc.col + "," + mc.row] = true;
    });
    var offDeckText = offDeck.length ? "not on deck: " + offDeck.map(function (p) {
      return p.d.kind + " · slot " + (p.d.slot || "?") + " (" + p.unplaced + ")";
    }).join("   ") : "";

    // DS-148: persistent layers, created once and reused across renders —
    // defs (static gradients), g.base (slab + grid + connector dots + labels),
    // g.modules (one keyed g.module per serial), g.dots-top (occupied
    // connectors drawn over the modules). The slab layer is re-drawn only when
    // its own inputs change; each module group only when its own signature
    // changes; unchanged groups are left completely untouched (no DOM churn,
    // no flash). Module coordinates (OX/OY/U) are unchanged.
    var placeSig = devicesSignature() + "|" + orientation + "|" + Object.keys(MATRIX).length;
    var slabSig = placeSig + "|base=" + JSON.stringify((state.controls || {}).base || null);
    var slabChanged = slabSig !== lastSlabSig;
    var placeChanged = placeSig !== lastPlaceSig;
    lastSlabSig = slabSig;
    lastPlaceSig = placeSig;

    var defs = svg.querySelector("defs");
    if (!defs) {
      // DS-127/DS-132: hubdeck gradients (hubdeck-upstream DeckView.tsx Defs) —
      // dark board, bevelled module bodies, gloss/dome over glass, knurled
      // metal, recessed trays. Pure SVG defs, no deps.
      defs = svgEl("defs", {}, svg);
      function lingrad(id, stops, x1, y1, x2, y2) {
        var g = svgEl("linearGradient", { id: id, x1: x1, y1: y1, x2: x2, y2: y2 }, defs);
        stops.forEach(function (s) {
          svgEl("stop", { offset: s[0], "stop-color": s[1], "stop-opacity": s[2] === undefined ? 1 : s[2] }, g);
        });
      }
      function radgrad(id, cx, cy, r, stops) {
        var g = svgEl("radialGradient", { id: id, cx: cx, cy: cy, r: r }, defs);
        stops.forEach(function (s) {
          svgEl("stop", { offset: s[0], "stop-color": s[1], "stop-opacity": s[2] === undefined ? 1 : s[2] }, g);
        });
      }
      lingrad("ds-board", [[0, "#25242c"], [1, "#121116"]], 0, 0, 0, 1);
      lingrad("ds-bevel", [[0, "#34343c"], [0.35, "#16161a"], [1, "#060607"]], 0, 0, 0, 1);
      lingrad("ds-mod", [[0, "#1b1b20"], [1, "#111115"]], 0, 0, 0, 1);
      lingrad("ds-gloss", [[0, "#ffffff", 0.1], [0.35, "#ffffff", 0.02], [0.36, "#ffffff", 0], [1, "#ffffff", 0]], 0, 0, 1, 1);
      lingrad("ds-hl", [[0, "#ffffff", 0.16], [0.3, "#ffffff", 0.04], [1, "#ffffff", 0.015]], 0, 0, 0, 1);
      lingrad("ds-recess", [[0, "#000000", 0.9], [0.5, "#000000", 0.3], [1, "#ffffff", 0.09]], 0, 0, 0, 1);
      lingrad("ds-cyl", [[0, "#040405"], [0.2, "#2c2b33"], [0.4, "#72717d"], [0.56, "#3b3a43"], [1, "#040405"]], 0, 0, 0, 1);
      lingrad("ds-thumb", [[0, "#4a4954"], [0.5, "#24232b"], [1, "#15141a"]], 0, 0, 0, 1);
      lingrad("ds-knurl", [[0, "#5a5a63"], [0.3, "#1e1e23"], [0.55, "#3c3c44"], [1, "#0c0c0e"]], 0, 0, 1, 1);
      lingrad("ds-accent", [[0, "#c9c9d2", 0.2], [0.5, "#d6d6de", 0.75], [1, "#c9c9d2", 0.2]], 0, 0, 0, 1);
      lingrad("ds-capside", [[0, "#1a1a1f"], [1, "#020203"]], 0, 0, 1, 1);
      lingrad("ds-matte", [[0, "#ffffff", 0.035], [1, "#ffffff", 0]], 0, 0, 0, 1);
      lingrad("ds-sheen", [[0, "#ffffff", 0.09], [0.45, "#ffffff", 0]], 0, 0, 1, 1);
      radgrad("ds-knob", 0.38, 0.3, 0.8, [[0, "#55545f"], [0.55, "#26252d"], [1, "#0f0f13"]]);
      radgrad("ds-cap", 0.42, 0.36, 0.72, [[0, "#34333c"], [1, "#17161c"]]);
      radgrad("ds-bezel", 0.4, 0.3, 0.8, [[0, "#2a2a30"], [0.55, "#0d0d10"], [1, "#050506"]]);
      radgrad("ds-scr", 0.5, 0.4, 0.62, [[0, "#1a1524"], [1, "#050408"]]);
      radgrad("ds-dome", 0.42, 0.18, 0.75, [[0, "#ffffff", 0.2], [0.45, "#ffffff", 0.04], [1, "#ffffff", 0]]);
      radgrad("ds-vign", 0.5, 0.5, 0.72, [[0.62, "#000000", 0], [1, "#000000", 0.55]]);
      // DS-144: rainbow LED mode paints a rainbow gradient instead of a solid color
      lingrad("ds-rainbow", [[0, "#ff004c"], [0.2, "#ff8a00"], [0.4, "#ffee00"], [0.6, "#00d26a"], [0.8, "#0091ff"], [1, "#b300ff"]], 0, 0, 1, 1);
      // soft shadow filter for the static slab only (module caps use stacked
      // rects, so a moving cap never re-runs a blur)
      var filt = svgEl("filter", { id: "ds-soft", x: "-50%", y: "-50%", width: "200%", height: "200%" }, defs);
      svgEl("feGaussianBlur", { stdDeviation: 3 }, filt);
      var filtB = svgEl("filter", { id: "ds-blur", x: "-25%", y: "-25%", width: "150%", height: "150%" }, defs);
      svgEl("feGaussianBlur", { stdDeviation: 19 }, filtB);
      // clip for the dial's round screen — userSpaceOnUse in the dial group's
      // local frame (the dial group is translated to the module center, and the
      // screen image sits at (-50,-50)..(50,50) there, centered on the body)
      var dclip = svgEl("clipPath", { id: "ds-dclip" }, defs);
      svgEl("circle", { cx: 0, cy: 0, r: 50 }, dclip);
      // clip for a fader cap's ribbed front face (36x24 at the cap origin)
      var fclip = svgEl("clipPath", { id: "ds-fclip" }, defs);
      svgEl("rect", { x: 0, y: 0, width: 36, height: 24, rx: 8 }, fclip);
    }
    var slab = svg.querySelector("g.base");
    if (!slab) { slab = svgEl("g", { "class": "base" }, svg); }
    var modG = svg.querySelector("g.modules");
    if (!modG) { modG = svgEl("g", { "class": "modules" }, svg); }
    var dotsG = svg.querySelector("g.dots-top");
    if (!dotsG) { dotsG = svgEl("g", { "class": "dots-top" }, svg); }

    function connDot(key, onTop) {
      var parts = key.split(","), cc = +parts[0], cr = +parts[1];
      if (cc < 0 || cc >= cols || cr < 0 || cr >= rows) { return; }
      if ((occupied[key] ? true : false) !== onTop) { return; }
      svgEl("circle", {
        cx: OX + cc * U + CELL / 2, cy: OY + cr * U + CELL / 2, r: 6,
        "class": "conn-dot" + (occupied[key] ? " occupied" : "")
      }, onTop ? dotsG : slab);
    }

    // ---- base slab (re-drawn only when its inputs changed) -------------------
    // DS-132: hubdeck board — drop shadow, rim highlight, fine grid, and a
    // connector dot at every perimeter cell that has a matrix entry (the
    // physical connectors of the base, as drawn in deck-map.svg); the dot at
    // a placed module's own connector cell is drawn on top in accent color.
    if (slabChanged) {
      while (slab.firstChild) { slab.removeChild(slab.firstChild); }
      while (dotsG.firstChild) { dotsG.removeChild(dotsG.firstChild); }
      // DS-144: base ring LED (/controls/base/led) — a soft glow under the slab plus a
      // lit rim, opacity scaled by the LED brightness. Drawn first so it sits under
      // everything else on the slab.
      var baseLed = (state.controls && state.controls.base && state.controls.base.led) || null;
      var basePaint = ledPaint(baseLed), baseOp = ledOpacity(baseLed);
      if (basePaint && baseOp > 0) {
        svgEl("rect", {
          x: OX - 22, y: OY - 16, width: cols * U - GAP + 44, height: rows * U - GAP + 32, rx: 38,
          fill: basePaint, opacity: 0.16 * baseOp, filter: "url(#ds-blur)", "class": "base-glow", "pointer-events": "none"
        }, slab);
      }
      svgEl("rect", { x: OX - 14, y: OY - 8, width: cols * U - GAP + 28, height: rows * U - GAP + 24, rx: 30, fill: "#000", opacity: 0.55, filter: "url(#ds-blur)" }, slab);
      svgEl("rect", { x: OX, y: OY, width: cols * U - GAP, height: rows * U - GAP, rx: 18, "class": "slab", fill: "url(#ds-board)" }, slab);
      if (basePaint && baseOp > 0) {
        svgEl("rect", {
          x: OX + 1.5, y: OY + 1.5, width: cols * U - GAP - 3, height: rows * U - GAP - 3, rx: 16.5,
          fill: "none", stroke: basePaint, "stroke-width": 2.2, opacity: 0.85 * baseOp, "class": "base-led-rim", "pointer-events": "none"
        }, slab);
      }
      svgEl("rect", { x: OX + 1.5, y: OY + 1.5, width: cols * U - GAP - 3, height: rows * U - GAP - 3, rx: 16.5, fill: "none", stroke: "rgba(255,255,255,0.4)", "stroke-width": 0.7 }, slab);
      for (var gy = 0; gy < rows; gy++) for (var gx = 0; gx < cols; gx++)
        svgEl("rect", { x: OX + gx * U, y: OY + gy * U, width: CELL, height: CELL, "class": "gridcell" }, slab);
      // connector dots: every (col,row) the placement matrix maps a module to.
      // Free connectors are drawn under the modules; a connector under a placed
      // module is re-drawn on top in accent color (the module is plugged in).
      Object.keys(connCells).forEach(function (key) { connDot(key, false); });
      svgText(slab, OX + 12, OY + 20, "MasterHub base " + cols + "×" + rows, "slab-label");
      Object.keys(connCells).forEach(function (key) { connDot(key, true); });
      if (offDeckText) {
        // drawn just under the slab (inside the bottom margin) so the cropped
        // viewBox below does not have to keep the full fixed margin for it
        svgText(slab, OX, OY + rows * U - GAP + 30, offDeckText, "slab-label");
      }
    }
    if (placeChanged) {
      while (modG.firstChild) { modG.removeChild(modG.firstChild); }
      modSigs = {};
    }

    // ---- module groups, keyed by serial and re-drawn only on change -----------
    frameTargets = {};
    function findMod(serial) {
      var found = null;
      Array.prototype.forEach.call(modG.children, function (ch) {
        if (ch.getAttribute && ch.getAttribute("data-serial") === serial) { found = ch; }
      });
      return found;
    }
    placed.forEach(function (p) {
      if (p.unplaced) { return; }
      var msig = moduleSignature(p);
      var g = findMod(p.serial);
      if (g && modSigs[p.serial] === msig) {
        // unchanged: keep the group (and its streamed <image> elements) as-is
      } else {
        // DS-131: harvest the streamed <image> elements before replacing the
        // group and re-attach them to the rebuilt module — the element (with
        // its href and decoded bitmap) survives, so a screen never blanks.
        var reuse = g ? g.querySelectorAll("image.frameshot") : null;
        if (g) { modG.removeChild(g); }
        g = drawModule(modG, p.d, p.serial, p, FOOTPRINT[p.d.kind] || [2, 1], OX, OY, CELL, GAP, reuse);
        modSigs[p.serial] = msig;
      }
      frameTargets[p.d.kind] = {
        imgs: Array.prototype.slice.call(g.querySelectorAll("image.frameshot")),
        sha: (frameCache[p.d.kind] || {}).sha || null
      };
    });
    // drop groups whose serial is no longer placed on the deck
    Array.prototype.slice.call(modG.children).forEach(function (ch) {
      var s = ch.getAttribute("data-serial");
      var still = placed.some(function (p) { return !p.unplaced && p.serial === s; });
      if (!still) { modG.removeChild(ch); delete modSigs[s]; }
    });

    // DS-148: crop the viewBox to the drawn content (slab + module bodies +
    // off-deck strip) instead of always using the full fixed margin, so the
    // deck map fills the pane's width. Module coordinates above are unchanged.
    var PAD = 64;
    var minX = OX - PAD, minY = OY - PAD;
    var maxX = OX + cols * U - GAP + PAD, maxY = OY + rows * U - GAP + PAD;
    placed.forEach(function (p) {
      if (p.unplaced) { return; }
      var mx = OX + p.col * U, my = OY + p.row * U;
      var mw = p.w * CELL + (p.w - 1) * GAP, mh = p.h * CELL + (p.h - 1) * GAP;
      if (mx - 8 < minX) { minX = mx - 8; }
      if (my - 8 < minY) { minY = my - 8; }
      if (mx + mw + 8 > maxX) { maxX = mx + mw + 8; }
      if (my + mh + 8 > maxY) { maxY = my + mh + 8; }
    });
    if (offDeckText) {
      // the off-deck strip sits under the slab's left edge; cover its extent
      // (monospace ~7.2px/char at 12px) without keeping the full margin
      if (OX - 8 < minX) { minX = OX - 8; }
      if (OY + rows * U - GAP + 44 > maxY) { maxY = OY + rows * U - GAP + 44; }
      var tw = OX + 10 + 7.5 * offDeckText.length;
      if (tw > maxX) { maxX = tw; }
    }
    minX = Math.max(0, minX); minY = Math.max(0, minY);
    maxX = Math.min(W, maxX); maxY = Math.min(H, maxY);
    var vb = minX + " " + minY + " " + (maxX - minX) + " " + (maxY - minY);
    if (svg.getAttribute("viewBox") !== vb) { svg.setAttribute("viewBox", vb); }

    applyCachedFrames(); // DS-126/DS-131: re-apply streamed frames to the (reused) <image> elements, same synchronous pass
  }

  // DS-132 key-panel geometry (hubdeck DeckView.tsx Keys + the daemon's panel
  // layout, crates/ds-daemon/src/frames/encode.rs: 480x272 panel, 15 key
  // windows of 72x72 at these top-left corners, row-major).
  var PANEL_W = 480, PANEL_H = 272, KEY_TILE = 72;
  var KEY_WIN_X = [5, 104, 203, 303, 402], KEY_WIN_Y = [1, 101, 199];
  var KW = 54.5, KH = Math.round(((KW * 75) / 79) * 10) / 10, KGX = 7.6, KGY = 7.6, KP = 0.8;
  var KGRID_W = 5 * KW + 4 * KGX;
  var KPANEL_M = 20, KPLATE_H = 18;
  var KPANEL_H = KPANEL_M + 3 * KH + 2 * KGY + 12 + KPLATE_H + KPANEL_M;

  // Draws one module at its grid spot. The body is placed in board space; the
  // content is drawn in the module's own (unrotated) frame inside a rotated group,
  // so e.g. fader caps always travel along the module's long axis.
  // `reuseImgs` (DS-131): image elements harvested from the previous render of
  // this same serial, re-attached instead of re-created so the streamed frame
  // never blanks across a re-render.
  // DS-132: module drawings follow the hubdeck reference (DeckView.tsx):
  // glass key grid, domed dial, wells + knurled knobs, fader tray with ribbed
  // caps, ribbed rollers with end caps.
  function drawModule(svg, d, serial, p, fp, OX, OY, CELL, GAP, reuseImgs) {
    var U = CELL + GAP;
    var x = OX + p.col * U, y = OY + p.row * U;
    var w = p.w * CELL + (p.w - 1) * GAP, h = p.h * CELL + (p.h - 1) * GAP;
    var w0 = fp[0] * CELL + (fp[0] - 1) * GAP, h0 = fp[1] * CELL + (fp[1] - 1) * GAP;
    var disc = d.connection === "disconnected";
    var reimgs = reuseImgs ? Array.prototype.slice.call(reuseImgs) : [];
    function takeImg() { return reimgs.length ? reimgs.shift() : null; }
    function armImg(img, attrs, kind) {
      // DS-131: a reused image keeps its href; a new one is created WITH the
      // cached href already set — never appended empty, never cleared.
      Object.keys(attrs).forEach(function (k) { img.setAttribute(k, attrs[k]); });
      var fc = frameCache[kind];
      if (fc && img.getAttribute("href") !== fc.href) { img.setAttribute("href", fc.href); }
      return img;
    }
    var g = svgEl("g", { "class": "module m-" + d.kind + (disc ? " disconnected" : ""), "data-serial": serial, transform: "translate(" + x + "," + y + ")" }, svg);
    // DS-156: a module placed by the local fallback solver (no daemon placement)
    // is marked subtly — hover tooltip only
    if (p && p.local) {
      svgEl("title", {}, g).textContent =
        "solved locally (daemon reported no placement for this module)";
    }
    // hubdeck ModuleBody: bevelled dark body, black inner edge, face gradient,
    // top highlight, gloss, and the light-grey accent on one short side
    svgEl("rect", { x: 3, y: 3, width: w - 6, height: h - 6, rx: 17, "class": "body-outer" }, g);
    svgEl("rect", { x: 3.5, y: 3.5, width: w - 7, height: h - 7, rx: 16.5, "class": "body-edge" }, g);
    svgEl("path", { d: "M" + (w - 5.5) + " 20V" + (h - 20), stroke: "url(#ds-accent)", "stroke-width": 3, "stroke-linecap": "round", fill: "none", "class": "body-accent" }, g);
    svgEl("rect", { x: 8, y: 8, width: w - 16, height: h - 16, rx: 12, "class": "body" }, g);
    svgEl("rect", { x: 8.5, y: 8.5, width: w - 17, height: h - 17, rx: 11.5, "class": "body-hl" }, g);
    svgEl("rect", { x: 8, y: 8, width: w - 16, height: h - 16, rx: 12, fill: "url(#ds-gloss)", "class": "body-gloss", "pointer-events": "none" }, g);
    svgText(g, 8, 15, d.kind + " · slot " + (d.slot || "?") + " · " + p.rot + "°", "mod-label");
    var inner = svgEl("g", { transform: "translate(" + (w / 2) + "," + (h / 2) + ") rotate(" + (-p.rot) + ") translate(" + (-(w0 / 2)) + "," + (-(h0 / 2)) + ")" }, g);
    var c = state.controls || {};

    function recess(ix, iy, iw, ih, irx, fill) {
      svgEl("rect", { x: ix, y: iy, width: iw, height: ih, rx: irx, fill: fill || "#0c0c0f", "class": "tray" }, inner);
      svgEl("rect", { x: ix + 0.5, y: iy + 0.5, width: iw - 1, height: ih - 1, rx: irx - 0.5, "class": "tray-edge" }, inner);
    }

    if (d.kind === "keys") {
      // hubdeck Keys: recessed matte panel, 15 glass keys (each showing its
      // 72x72 window of the streamed 480x272 panel frame), blank plate below.
      var KX0 = (w0 - KGRID_W) / 2;
      var PANEL_Y = (h0 - KPANEL_H) / 2, KY0 = PANEL_Y + KPANEL_M;
      var PLATE_Y = KY0 + 3 * KH + 2 * KGY + 12;
      // DS-144: keys backlight (/controls/keys/<n>/brightness, one device-wide report)
      // — soft warm glow behind the key panel, brighter with the backlight level.
      var kbl = keysBacklight(c);
      if (kbl > 0) {
        svgEl("rect", {
          x: KX0 - KPANEL_M - 7, y: PANEL_Y - 7, width: KGRID_W + 2 * KPANEL_M + 14, height: KPANEL_H + 14, rx: 12,
          fill: "#ffedc9", opacity: 0.05 + 0.30 * (kbl / 100), filter: "url(#ds-soft)", "class": "bl-glow", "pointer-events": "none"
        }, inner);
      }
      recess(KX0 - KPANEL_M, PANEL_Y, KGRID_W + 2 * KPANEL_M, KPANEL_H, 8, "#0c0c0e");
      svgEl("rect", { x: KX0 - KPANEL_M + 1, y: PANEL_Y + 1, width: KGRID_W + 2 * KPANEL_M - 2, height: KPANEL_H - 2, rx: 7, fill: "url(#ds-matte)", "pointer-events": "none" }, inner);
      svgEl("rect", { x: KX0, y: PLATE_Y, width: KGRID_W, height: KPLATE_H, rx: 3, fill: "#0e0e11", stroke: "#000", "stroke-opacity": 0.85, "class": "plate" }, inner);
      svgEl("rect", { x: KX0 + 1, y: PLATE_Y + KPLATE_H - 5, width: KGRID_W - 2, height: 4, rx: 2, fill: "#fff", opacity: 0.035 }, inner);
      for (var i = 0; i < 15; i++) {
        var kx = KX0 + (i % 5) * (KW + KGX), ky = KY0 + Math.floor(i / 5) * (KH + KGY);
        var kg = svgEl("g", { transform: "translate(" + kx + "," + ky + ")", "class": "key" }, inner);
        svgEl("rect", { x: 0.5, y: 3.5, width: KW + 2, height: KH + 2, rx: 9, fill: "#000", opacity: 0.55, "class": "key-shadow" }, kg);
        svgEl("rect", { x: 1.4, y: 2.6, width: KW, height: KH, rx: 8, fill: "url(#ds-capside)", "class": "key-side" }, kg);
        svgEl("rect", { x: 0, y: 0, width: KW, height: KH, rx: 8, fill: "#060607", "class": "key-cap" }, kg);
        svgEl("rect", { x: KP, y: KP, width: KW - 2 * KP, height: KH - 2 * KP, rx: 7.4, fill: "#121216", "class": "key-window" }, kg);
        // this key's 72x72 window of the streamed panel frame, via a nested
        // svg viewBox slice (hubdeck's mirror approach); the <image> is reused
        // across re-renders (DS-131) and created with the cached href set
        var win = svgEl("svg", { x: KP, y: KP, width: KW - 2 * KP, height: KH - 2 * KP, viewBox: KEY_WIN_X[i % 5] + " " + KEY_WIN_Y[Math.floor(i / 5)] + " " + KEY_TILE + " " + KEY_TILE, preserveAspectRatio: "none", "class": "key-slice" }, kg);
        var img = takeImg() || svgEl("image", { "class": "frameshot" });
        armImg(img, { x: 0, y: 0, width: PANEL_W, height: PANEL_H, "class": "frameshot" }, "keys");
        win.appendChild(img);
        svgEl("rect", { x: 0, y: 0, width: KW, height: KH, rx: 8, fill: "url(#ds-vign)", "pointer-events": "none" }, kg);
        svgEl("rect", { x: 0, y: 0, width: KW, height: KH, rx: 8, fill: "url(#ds-dome)", "pointer-events": "none" }, kg);
        svgEl("rect", { x: 0.5, y: 0.5, width: KW - 1, height: KH - 1, rx: 7.5, fill: "none", stroke: "#fff", "stroke-opacity": 0.28, "stroke-width": 1, "class": "key-rim" }, kg);
        svgEl("path", { d: "M7 1.1H" + (KW - 7), fill: "none", stroke: "#fff", "stroke-opacity": 0.8, "stroke-width": 1.1, "stroke-linecap": "round", "class": "key-hi" }, kg);
      }
    } else if (d.kind === "dial") {
      // hubdeck Dial: raised pad, knurled turning cylinder, thick glossy bezel,
      // round screen (the streamed 240x240 frame, clipped) with glass dome.
      svgEl("rect", { x: 16, y: 16, width: 168, height: 168, rx: 22, fill: "url(#ds-bevel)", "class": "dial-pad" }, inner);
      svgEl("rect", { x: 16.5, y: 16.5, width: 167, height: 167, rx: 21.5, fill: "none", stroke: "#fff", "stroke-opacity": 0.12 }, inner);
      svgEl("rect", { x: 20, y: 20, width: 160, height: 160, rx: 19, fill: "url(#ds-mod)", "class": "dial-pad-in" }, inner);
      var dv = c.dial && typeof c.dial.value === "number" ? c.dial.value : 0;
      var ang = -120 + (dv / 100) * 240;
      var dc = svgEl("g", { transform: "translate(100,100)" }, inner);
      // DS-144: dial backlight (/controls/dial/brightness) — halo under the dial and a
      // lit ring just outside the bezel, opacity scaled by the backlight level.
      var dbl = c.dial && typeof c.dial.brightness === "number" ? c.dial.brightness : 0;
      if (dbl > 0) {
        svgEl("circle", { cx: 0, cy: 0, r: 92, fill: "#ffe9c4", opacity: 0.12 * (dbl / 100), filter: "url(#ds-soft)", "class": "led-halo bl-glow", "pointer-events": "none" }, dc);
      }
      svgEl("circle", { cx: 0, cy: 3, r: 84, fill: "#000", opacity: 0.65, "class": "dial-shadow" }, dc);
      var turn = svgEl("g", { transform: "rotate(" + ang + ")" }, dc);
      svgEl("circle", { cx: 0, cy: 0, r: 83, fill: "url(#ds-knurl)", "class": "dial-knurl" }, turn);
      svgEl("circle", { cx: 0, cy: 0, r: 81.6, fill: "none", stroke: "#000", "stroke-opacity": 0.55, "stroke-width": 2.6, "stroke-dasharray": "1 1.3", "class": "dial-dash" }, turn);
      svgEl("circle", { cx: 0, cy: 0, r: 82.6, fill: "none", stroke: "#fff", "stroke-opacity": 0.16, "stroke-width": 1 }, turn);
      svgEl("rect", { x: -1.2, y: -83, width: 2.4, height: 6, rx: 1.2, fill: "#fff", opacity: 0.55, "class": "dial-notch" }, turn);
      svgEl("rect", { x: -1.5, y: -76, width: 3, height: 10, rx: 1.5, fill: "#e6edf3", opacity: 0.9, "class": "dial-tick" }, turn);
      svgEl("circle", { cx: 0, cy: 0, r: 76, fill: "url(#ds-bezel)", stroke: "#000", "stroke-opacity": 0.8, "stroke-width": 1, "class": "dial-bezel" }, dc);
      if (dbl > 0) {
        svgEl("circle", { cx: 0, cy: 0, r: 79.5, fill: "none", stroke: "#ffe9c4", "stroke-width": 2.6, opacity: 0.15 + 0.65 * (dbl / 100), "class": "led-ring dial-bl-ring", "pointer-events": "none" }, dc);
      }
      svgEl("circle", { cx: 0, cy: 0, r: 52.5, fill: "#000", stroke: "#fff", "stroke-opacity": 0.08, "stroke-width": 1 }, dc);
      svgEl("circle", { cx: 0, cy: 0, r: 50, fill: "url(#ds-scr)", "class": "screen" }, dc);
      // DS-148: the screen frame is centered on the dial body in the dial
      // group's local frame (dc is translated to the module center and the
      // clip circle sits at 0,0), so it stays on the body at any rotation
      // instead of hanging off one side of the module.
      var dimg = takeImg() || svgEl("image", { "class": "frameshot" });
      armImg(dimg, { x: -50, y: -50, width: 100, height: 100, "clip-path": "url(#ds-dclip)", "class": "frameshot", preserveAspectRatio: "xMidYMid meet" }, "dial");
      dc.appendChild(dimg);
      svgEl("circle", { cx: 0, cy: 0, r: 50, fill: "url(#ds-dome)", "pointer-events": "none", "class": "dial-dome" }, dc);
    } else if (d.kind === "knobs") {
      // hubdeck Knobs: recessed face with a Y ridge, three wells with LED rings,
      // knurled cylinders with brushed caps and a pointer tick.
      var kn = c.knobs || {};
      recess(14, 14, 172, 172, 10);
      var ridge = "M100 92V16M100 92L22 178M100 92L178 178";
      svgEl("path", { d: ridge, stroke: "#000", "stroke-opacity": 0.8, "stroke-width": 3.5, "stroke-linecap": "round", fill: "none", "class": "knob-ridge" }, inner);
      svgEl("path", { d: ridge, stroke: "#fff", "stroke-opacity": 0.07, "stroke-width": 1.2, "stroke-linecap": "round", fill: "none", transform: "translate(-1,-1)" }, inner);
      var KNOB_AT = [[146, 60], [54, 60], [100, 142]]; // physical order: 2 top-left, 1 top-right, 3 below
      for (var k = 0; k < 3; k++) {
        var kc = kn[String(k)] || {};
        var kv = typeof kc.value === "number" ? kc.value : 0;
        var ka = -120 + (kv / 100) * 240;
        var kx = KNOB_AT[k][0], ky = KNOB_AT[k][1];
        // DS-144: ring paint = led color (rainbow mode → gradient), opacity by brightness
        var kpaint = ledPaint(kc.led), kop = ledOpacity(kc.led);
        var kg2 = svgEl("g", { "class": "knob-well" }, inner);
        svgEl("circle", { cx: kx, cy: ky, r: 33, fill: "#08080a", "class": "well" }, kg2);
        svgEl("circle", { cx: kx, cy: ky, r: 29.5, fill: "none", stroke: "#1c1c21", "stroke-width": 2.2, "class": "well-ring" }, kg2);
        if (kpaint && kop > 0) {
          svgEl("circle", { cx: kx, cy: ky, r: 42, fill: kpaint, opacity: 0.18 * kop, "class": "led-halo" }, kg2);
          // DS-146: the knob module has no screen — its streamable visual is the
          // LED ring, so it is drawn as a SEGMENTED ring (24 segments) plus the
          // value arc from the min-stop to the knob pointer. kg2 lives in the
          // module-local `inner` group, which is rotated by the module's rot
          // about the module center, so the segment positions rotate with the
          // module in any orientation (0/90/180/270, flat or vertical base).
          var R = 29.5, CIRC = 2 * Math.PI * R, SEG = 24;
          var dash = (CIRC * 0.62 / SEG).toFixed(2) + " " + (CIRC * 0.38 / SEG).toFixed(2);
          svgEl("circle", { cx: kx, cy: ky, r: R, fill: "none", stroke: kpaint, "stroke-width": 5, opacity: 0.8 * kop, "stroke-dasharray": dash, "class": "led-ring" }, kg2);
          svgEl("circle", { cx: kx, cy: ky, r: R, fill: "none", stroke: kpaint, "stroke-width": 2.2, opacity: kop, "class": "led-ring2" }, kg2);
          // value arc: from the min-stop (-120 deg) to the knob angle ka (SVG
          // rotate convention: 0 = up, positive = clockwise)
          var pt = function (a) {
            var rad = a * Math.PI / 180;
            return [kx + R * Math.sin(rad), ky - R * Math.cos(rad)];
          };
          var p0 = pt(-120), p1 = pt(ka);
          var large = (ka - (-120)) > 180 ? 1 : 0;
          svgEl("path", {
            d: "M" + p0[0].toFixed(1) + " " + p0[1].toFixed(1) +
               "A" + R + " " + R + " 0 " + large + " 1 " + p1[0].toFixed(1) + " " + p1[1].toFixed(1),
            fill: "none", stroke: kpaint, "stroke-width": 5.6, "stroke-linecap": "round",
            opacity: 0.95 * kop, "class": "led-ring-val", "pointer-events": "none"
          }, kg2);
          // min-stop index dot: makes the ring's rotation visible at a glance
          svgEl("circle", { cx: p0[0], cy: p0[1], r: 2.6, fill: kpaint, opacity: 0.9 * kop, "class": "led-ring-stop", "pointer-events": "none" }, kg2);
        }
        svgEl("circle", { cx: kx, cy: ky + 2.5, r: 26, fill: "#000", opacity: 0.7, "class": "knob-shadow" }, kg2);
        svgEl("circle", { cx: kx, cy: ky, r: 26, fill: "url(#ds-knurl)", "class": "knob" }, kg2);
        var kt = svgEl("g", { transform: "translate(" + kx + "," + ky + ") rotate(" + ka + ")" }, kg2);
        svgEl("circle", { cx: 0, cy: 0, r: 25, fill: "none", stroke: "#000", "stroke-opacity": 0.55, "stroke-width": 2.2, "stroke-dasharray": "1 1.2" }, kt);
        svgEl("circle", { cx: 0, cy: 0, r: 21, fill: "url(#ds-cap)", stroke: "#fff", "stroke-opacity": 0.14, "stroke-width": 1, "class": "knob-cap" }, kt);
        [16, 11, 6].forEach(function (rr) {
          svgEl("circle", { cx: 0, cy: 0, r: rr, fill: "none", stroke: "#fff", "stroke-opacity": 0.05, "stroke-width": 1 }, kt);
        });
        svgEl("line", { x1: 0, y1: -11, x2: 0, y2: -18, stroke: "#fff", "stroke-opacity": 0.85, "stroke-width": 2, "stroke-linecap": "round", "class": "dial-tick" }, kt);
      }
    } else if (d.kind === "faders") {
      // hubdeck Faders: recessed tray, five slots, half-cylinder caps with a
      // ribbed front and stacked drop shadows, the LED glowing in the slot
      // below the cap.
      var fa = c.faders || {};
      recess(10, 10, w0 - 20, h0 - 20, 10);
      var top = 0.22 * h0, bottom = 0.78 * h0;
      for (var f = 0; f < 5; f++) {
        var cx = w0 * (0.5 + f) / 5;
        var fv = (fa[String(f)] && typeof fa[String(f)].value === "number") ? fa[String(f)].value : 50;
        var ty = bottom - (bottom - top) * fv / 100;
        var fpaint = ledPaint(fa[String(f)] && fa[String(f)].led), fop = ledOpacity(fa[String(f)] && fa[String(f)].led);
        svgEl("rect", { x: cx - 3.5, y: top - 8, width: 7, height: bottom - top + 16, rx: 3.5, "class": "slot" }, inner);
        if (fpaint && fop > 0) {
          var glowH = Math.max(0, bottom + 12 - ty - 6);
          svgEl("rect", { x: cx - 6, y: ty + 6, width: 12, height: glowH, rx: 6, fill: fpaint, opacity: 0.25 * fop, "class": "led-glow" }, inner);
          svgEl("rect", { x: cx - 1.2, y: ty + 8, width: 2.4, height: Math.max(0, bottom + 10 - ty - 8), rx: 1.2, fill: fpaint, opacity: 0.8 * fop, "class": "led-core" }, inner);
        }
        svgEl("rect", { x: cx - 24, y: ty - 13, width: 48, height: 31, rx: 12, fill: "#000", opacity: 0.15, "class": "cap-shadow" }, inner);
        svgEl("rect", { x: cx - 22.5, y: ty - 12, width: 45, height: 28.5, rx: 10.5, fill: "#000", opacity: 0.25, "class": "cap-shadow" }, inner);
        svgEl("rect", { x: cx - 21, y: ty - 11, width: 42, height: 26, rx: 9, fill: "#000", opacity: 0.35, "class": "cap-shadow" }, inner);
        svgEl("rect", { x: cx - 18, y: ty - 12, width: 36, height: 24, rx: 8, "class": "cap" }, inner);
        var ribg = svgEl("g", { "clip-path": "url(#ds-fclip)", transform: "translate(" + (cx - 18) + "," + (ty - 12) + ")" }, inner);
        svgEl("path", { d: "M-4 24L8 10M4 24L16 10M12 24L24 10M20 24L32 10M28 24L40 10", stroke: "#000", "stroke-opacity": 0.6, "stroke-width": 1.3, fill: "none", "class": "cap-rib" }, ribg);
        svgEl("path", { d: "M" + (cx - 12) + " " + (ty - 10.5) + "h24", stroke: "#fff", "stroke-opacity": 0.25, "stroke-width": 0.8, "stroke-linecap": "round", fill: "none", "class": "cap-hi" }, inner);
      }
    } else if (d.kind === "rollers") {
      // hubdeck Rollers: recessed trough along the module's long axis, end caps
      // at both ends, a ribbed coupling in the middle, two ribbed wheels.
      var ro = c.rollers || {};
      recess(22, 18, w0 - 44, h0 - 36, 14);
      var capW2 = 12, capH2 = 44;
      [[24, 0], [h0 - 24 - capW2, 1]].forEach(function (cap) {
        svgEl("rect", { x: 28, y: cap[0], width: w0 - 56, height: capW2, rx: 5, fill: "url(#ds-cyl)", stroke: "#000", "stroke-opacity": 0.6, "stroke-width": 1, "class": "roller-endcap" }, inner);
      });
      // ribbed coupling in the middle
      var coup = svgEl("g", { "class": "roller-coupling" }, inner);
      svgEl("rect", { x: 27, y: h0 / 2 - 9, width: w0 - 54, height: 18, rx: 5, fill: "url(#ds-cyl)", stroke: "#000", "stroke-opacity": 0.7, "stroke-width": 1 }, coup);
      for (var cl = 0; cl < 3; cl++)
        svgEl("line", { x1: 31 + cl * 5, y1: h0 / 2 - 8, x2: 31 + cl * 5, y2: h0 / 2 + 8, "class": "rib" }, coup);
      for (var r2 = 0; r2 < 2; r2++) {
        var rc = ro[String(r2)] || {};
        var ry = r2 === 0 ? 24 + capW2 + 2 : h0 / 2 + 9 + 2;
        var rh = (r2 === 0 ? h0 / 2 - 9 - 2 : h0 - 24 - capW2 - 2) - ry;
        var rw = w0 - 60, rx = 30;
        var rpaint = ledPaint(rc.led), rop = ledOpacity(rc.led);
        var rattr = { x: rx, y: ry, width: rw, height: rh, rx: 4, "class": "roller" };
        if (rpaint && rop > 0) { rattr.fill = rpaint; rattr.opacity = 0.35 + 0.65 * rop; }
        svgEl("rect", rattr, inner);
        for (var rib = 1; rib < 14; rib++) {
          var ryp = ry + 4 + rib * (rh - 8) / 14;
          svgEl("line", { x1: rx + 2, y1: ryp, x2: rx + rw - 2, y2: ryp, "class": "rib" }, inner);
          svgEl("line", { x1: rx + 2, y1: ryp + 1, x2: rx + rw - 2, y2: ryp + 1, "class": "rib-hi" }, inner);
        }
      }
    }
    g.addEventListener("click", function () { select({ type: "device", serial: serial }); });
    return g;
  }

  // ---- frame stream (screenshot stream over WS, DS-121/DS-126/DS-131) ---------------
  // frameCache lives OUTSIDE the re-created DOM: it holds the last DECODED frame
  // (data URL + sha) per target kind and survives every renderDeck(). A new frame
  // is first loaded into an off-DOM Image; only once it has decoded is it moved
  // into frameCache and swapped onto the visible <image> elements (href is only
  // ever replaced with a decoded frame, never cleared, never set mid-decode) —
  // so a screen keeps showing the old frame until the new one is ready. On a
  // re-render the existing <image> elements are re-attached (see renderDeck) and
  // re-armed from frameCache in the same synchronous pass, before any paint.
  var FRAME_KINDS = ["keys", "dial"];
  var FRAME_POLL_MS = 50;  // DS-126: <= 150 ms; DS-141: 140 ms capped the preview at 7.2 FPS (< 15), 50 ms gives 20 FPS and is cheap now that the daemon caches the fallback encode (preview.rs frame_cache)
  var frameCache = {};   // kind -> {sha, href} — last decoded frame
  var frameTargets = {}; // kind -> {imgs: [imageEl...], sha} — rebuilt by every renderDeck()
  var frameTimer = null;

  function startFramePolling() {
    if (frameTimer) { return; }
    frameTimer = setInterval(pollFrames, FRAME_POLL_MS);
    pollFrames();
  }
  function pollFrames() {
    if (!ws || ws.readyState !== 1) { return; }
    // Poll the fixed screen kinds, not the current DOM targets: polling starts on
    // preview.hello (before any module is drawn) and the answers land in
    // frameCache, so a screen lights up the moment its module appears.
    FRAME_KINDS.forEach(function (kind, i) {
      ws.send(JSON.stringify({ id: 900 + i, op: "frame", target: kind }));
    });
  }
  function applyFrameToTargets(kind) {
    var t = frameTargets[kind], c = frameCache[kind];
    if (t && c) {
      t.sha = c.sha;
      t.imgs.forEach(function (im) {
        if (im.getAttribute("href") !== c.href) { im.setAttribute("href", c.href); }
      });
    }
  }
  function handleFrame(msg) {
    var kind = msg.target === "dial" ? "dial" : "keys";
    if (msg.sha256 && msg.data) {
      var c = frameCache[kind];
      if (!c || c.sha !== msg.sha256) {
        // DS-131: decode off-DOM first; swap the href only when the new frame is
        // ready, so the <image> never blanks while a new frame loads.
        var href = "data:image/jpeg;base64," + msg.data;
        var sha = msg.sha256;
        var pre = new Image();
        pre.onload = function () {
          frameCache[kind] = { sha: sha, href: href };
          if (window.__frameFirstAt === undefined) {
            window.__frameFirstAt = performance.now();
            mark("first-frame"); // DS-148: time-to-first-frame
            logMarks();
          }
          applyFrameToTargets(kind);
        };
        pre.onerror = function () { /* undecodable frame: keep the old one on screen */ };
        pre.src = href;
        return;
      }
    }
    applyFrameToTargets(kind);
  }
  function applyCachedFrames() {
    Object.keys(frameTargets).forEach(function (kind) { applyFrameToTargets(kind); });
  }

  // ---- controls --------------------------------------------------------------
  // DS-144: each control's topics now include its led/backlight aspect topic
  // (deck/control/<control>/{led,backlight}) so bindings on those topics are shown.
  function controlList() {
    var c = state.controls || {};
    var list = [];
    function add(path, label, topics, shape) {
      list.push({ path: path, label: label, topics: topics, shape: shape });
    }
    if (c.panel) { add("/controls/panel", "panel", ["deck/control/panel", "deck/control/keys"], "panel"); }
    if (c.keys) {
      for (var i = 0; i <= 14; i++) {
        if (c.keys[String(i)]) { add("/controls/keys/" + i, "key " + i, ["deck/control/keys/" + i, "deck/control/keys/" + i + "/backlight"], "key"); }
      }
    }
    if (c.dial) { add("/controls/dial", "dial", ["deck/control/dial", "deck/control/dial/backlight"], "dial"); }
    if (c.knobs) { for (var k = 0; k <= 2; k++) { if (c.knobs[String(k)]) { add("/controls/knobs/" + k, "knob " + k, ["deck/control/knobs/" + k, "deck/control/knobs/" + k + "/led"], "knob"); } } }
    if (c.faders) { for (var f = 0; f <= 4; f++) { if (c.faders[String(f)]) { add("/controls/faders/" + f, "fader " + f, ["deck/control/faders/" + f, "deck/control/faders/" + f + "/led"], "fader"); } } }
    if (c.rollers) { for (var r = 0; r <= 1; r++) { if (c.rollers[String(r)]) { add("/controls/rollers/" + r, "roller " + r, ["deck/control/rollers/" + r, "deck/control/rollers/" + r + "/led"], "roller"); } } }
    if (c.base) { add("/controls/base", "base led", ["deck/control/base", "deck/control/base/led"], "base"); }
    return list;
  }

  // DS-144: the light state each control tile draws (led object or backlight %) —
  // part of the controls signature so a WS led/backlight event re-renders the tiles.
  function ledSignature() {
    var c = state.controls || {}, out = {};
    if (c.base) { out.base = c.base.led || null; }
    if (c.dial) { out.dial = { brightness: c.dial.brightness }; }
    ["keys", "knobs", "faders", "rollers"].forEach(function (kind) {
      var m = c[kind] || {};
      Object.keys(m).forEach(function (k) {
        var v = m[k] || {};
        out[kind + "." + k] = kind === "keys" ? (typeof v.brightness === "number" ? v.brightness : null) : (v.led || null);
      });
    });
    return JSON.stringify(out);
  }

  // DS-131: the controls panel only depends on which controls exist + the
  // selection, so it is skipped when neither changed. DS-144: + the light state.
  var lastCtlSig = null;
  function controlsSignature() {
    return controlList().map(function (ctl) { return ctl.path; }).join(",") + "|" +
      (selection && selection.type === "control" ? selection.path : "") + "|" + ledSignature();
  }

  function renderControls() {
    var sig = controlsSignature();
    if (sig === lastCtlSig) { return; }
    lastCtlSig = sig;
    var svg = document.getElementById("controls");
    while (svg.firstChild) { svg.removeChild(svg.firstChild); }
    var W = 660, H = 300;
    svg.setAttribute("viewBox", "0 0 " + W + " " + H);
    var list = controlList();
    var x = 10, y = 34;
    var kw = 56, kh = 40, gap = 6;
    list.forEach(function (ctl) {
      var w = ctl.shape === "panel" ? 150 : ctl.shape === "fader" ? 30 : ctl.shape === "dial" ? 64 : kw;
      var h = ctl.shape === "panel" ? 120 : ctl.shape === "fader" ? 110 : ctl.shape === "dial" ? 64 : kh;
      if (x + w > W - 10) { x = 10; y += 130; }
      var g = svgEl("g", { "class": "ctl" + (selection && selection.type === "control" && selection.path === ctl.path ? " selected" : ""), "data-path": ctl.path }, svg);
      // DS-144: light indicator on the tile — led ring for knob/dial/base, slot glow
      // for faders, backlight dot for keys/panel, roller bar for rollers
      var val = getPath(ctl.path) || {};
      var led = val.led || null;
      var bl = typeof val.brightness === "number" ? val.brightness : null;
      var paint = ledPaint(led), op = ledOpacity(led);
      if (ctl.shape === "dial" || ctl.shape === "knob") {
        svgEl("circle", { cx: x + w / 2, cy: y + h / 2, r: Math.min(w, h) / 2 - 2 }, g);
        if (paint && op > 0) {
          svgEl("circle", { cx: x + w / 2, cy: y + h / 2, r: Math.min(w, h) / 2 - 2, fill: "none", stroke: paint, "stroke-width": 4, opacity: 0.85 * op, "class": "led-ring" }, g);
        }
      } else {
        svgEl("rect", { x: x, y: y, width: w, height: h, rx: ctl.shape === "fader" ? 4 : 8 }, g);
        if (paint && op > 0 && ctl.shape === "fader") {
          svgEl("rect", { x: x + w / 2 - 2, y: y + h - 12, width: 4, height: 8, rx: 2, fill: paint, opacity: 0.85 * op, "class": "led-core" }, g);
        } else if (paint && op > 0) {
          svgEl("circle", { cx: x + w - 7, cy: y + 7, r: 3.4, fill: paint, opacity: 0.9 * op, "class": "led-halo" }, g);
        }
      }
      if (bl !== null && (ctl.shape === "key" || ctl.shape === "panel" || ctl.shape === "dial")) {
        svgEl("rect", { x: x + 4, y: y + h - 6, width: Math.max(0, (w - 8) * bl / 100), height: 3, rx: 1.5, fill: "#ffe9c4", opacity: 0.25 + 0.75 * bl / 100, "class": "bl-bar" }, g);
      }
      svgText(g, x + w / 2, y + h / 2 + 3, ctl.label, "label").setAttribute("text-anchor", "middle");
      g.addEventListener("click", function () { select({ type: "control", path: ctl.path }); });
      g.addEventListener("mouseenter", function () { select({ type: "control", path: ctl.path }); });
      x += w + gap;
    });
  }

  // ---- inspector -------------------------------------------------------------
  function getPath(path) {
    return path.split("/").filter(Boolean).reduce(function (o, s) {
      return (o && typeof o === "object") ? o[s] : undefined;
    }, state);
  }

  function coreDoc(do_) {
    if (!actions || !actions.core) { return null; }
    for (var i = 0; i < actions.core.length; i++) { if (actions.core[i].do === do_) { return actions.core[i]; } }
    return null;
  }

  function stepHtml(step) {
    var div = document.createElement("div");
    div.className = "step";
    var head = document.createElement("span");
    head.innerHTML = "";
    var doSpan = document.createElement("span");
    doSpan.className = "do";
    doSpan.textContent = step.do || "?";
    head.appendChild(doSpan);
    head.appendChild(document.createTextNode(" " + JSON.stringify(step)));
    div.appendChild(head);
    var meta = document.createElement("div");
    meta.className = "meta";
    if (step.do === "plugin" && actions && actions.plugins) {
      var plugin = null, action = null;
      actions.plugins.forEach(function (p) {
        if (p.id === step.id) {
          plugin = p;
          (p.actions || []).forEach(function (a) { if (a.id === step.action) { action = a; } });
        }
      });
      if (plugin) {
        meta.textContent = "plugin " + plugin.name + " v" + plugin.version +
          " · capabilities: " + (plugin.capabilities || []).join(", ");
        div.appendChild(meta);
        if (action) {
          var am = document.createElement("div");
          am.className = "meta";
          am.textContent = "action " + (action.name || action.id) + " — " + (action.description || "");
          div.appendChild(am);
          var pre = document.createElement("pre");
          pre.textContent = "params schema: " + JSON.stringify(action.params || {});
          div.appendChild(pre);
        }
        return div;
      }
      meta.textContent = "plugin " + step.id + " not registered";
    } else {
      var c = coreDoc(step.do);
      if (c) {
        meta.textContent = "capability: " + c.capability + " · args: " + Object.keys(c.args || {}).join(", ") +
          " — " + c.description;
      }
    }
    div.appendChild(meta);
    return div;
  }

  // DS-131: the inspector only depends on the selection and the selected value
  // (+ bindings for control selections) — skip when none of them changed.
  var lastInsSig = null;
  function inspectorSignature() {
    if (!selection) { return "none"; }
    var val = selection.type === "device" ? (state.devices || {})[selection.serial] : getPath(selection.path);
    return selection.type + "|" + (selection.type === "device" ? selection.serial : selection.path) +
      "|" + JSON.stringify(val === undefined ? null : val) + "|" + controlsSignature() +
      "|" + JSON.stringify(state.bindings || []);
  }

  function renderInspector() {
    var sig = inspectorSignature();
    if (sig === lastInsSig) { return; }
    lastInsSig = sig;
    var body = document.getElementById("inspector-body");
    body.innerHTML = "";
    if (!selection) {
      var p0 = document.createElement("p");
      p0.className = "hint";
      p0.textContent = "nothing selected — hover or click a control or module";
      body.appendChild(p0);
      return;
    }
    var title, val, ctl = null;
    if (selection.type === "device") {
      title = "/devices/" + selection.serial;
      val = (state.devices || {})[selection.serial];
    } else {
      title = selection.path;
      val = getPath(selection.path);
      ctl = controlList().filter(function (c) { return c.path === selection.path; })[0];
    }
    var h = document.createElement("h3");
    h.textContent = title;
    h.style.font = "12px ui-monospace, monospace";
    body.appendChild(h);
    // DS-144: a light row for controls with led/backlight state — swatch with
    // mode/color/brightness, or a backlight bar for keys/dial brightness.
    if (selection.type === "control" && val && typeof val === "object") {
      var led = val.led || null;
      var bl = typeof val.brightness === "number" ? val.brightness : null;
      if (led || bl !== null) {
        var row = document.createElement("div");
        row.className = "light-row";
        if (led) {
          var sw = document.createElement("span");
          sw.className = "led-swatch";
          var paint = led.mode === "rainbow"
            ? "linear-gradient(90deg,#ff004c,#ff8a00,#ffee00,#00d26a,#0091ff,#b300ff)"
            : (led.color || "#000");
          sw.style.background = paint;
          sw.style.opacity = String(ledOpacity(led));
          row.appendChild(sw);
          var lt = document.createElement("span");
          lt.className = "hint";
          lt.textContent = "led " + (led.mode || "?") + " " + (led.color || "—") +
            " · brightness " + (typeof led.brightness === "number" ? led.brightness : "?") + "%";
          row.appendChild(lt);
        } else {
          var bl2 = document.createElement("span");
          bl2.className = "hint";
          bl2.textContent = "backlight " + bl + "%";
          row.appendChild(bl2);
          var bar = document.createElement("div");
          bar.className = "bl-bar-track";
          var fill = document.createElement("div");
          fill.className = "bl-bar";
          fill.style.width = Math.max(0, Math.min(100, bl)) + "%";
          bar.appendChild(fill);
          row.appendChild(bar);
        }
        body.appendChild(row);
      }
    }
    var pre = document.createElement("pre");
    pre.textContent = JSON.stringify(val === undefined ? null : val, null, 1);
    body.appendChild(pre);
    if (selection.type === "device") { return; }
    var bound = (state.bindings || []).filter(function (b) {
      return ctl && controlHasBinding(ctl.topics, b.topic);
    });
    var label = document.createElement("div");
    label.className = "hint";
    label.textContent = bound.length ? bound.length + " bound action(s):" : "no bindings on this control's topics";
    body.appendChild(label);
    bound.forEach(function (b) {
      var div = document.createElement("div");
      div.className = "binding";
      var bid = document.createElement("div");
      bid.className = "bid";
      bid.textContent = b.id;
      var topic = document.createElement("div");
      topic.className = "topic";
      topic.textContent = b.topic + (b.when ? " when " + JSON.stringify(b.when) : "");
      div.appendChild(bid);
      div.appendChild(topic);
      (b.steps || []).forEach(function (s) { div.appendChild(stepHtml(s)); });
      body.appendChild(div);
    });
  }

  function select(sel) {
    selection = sel;
    renderControls();
    renderInspector();
  }

  // DS-131: one render per animation frame, not one per ws event and not on a
  // fixed 60 ms debounce. Every event that arrives before the next frame is
  // coalesced into a single renderAll() inside the rAF callback, so the DOM
  // mutations land in that frame's paint (event->paint <= one frame + render
  // time, instead of 60 ms + render time). The setTimeout fallback only fires
  // when rAF is throttled (hidden tab); whichever runs first cancels the other.
  function cancelPendingRender() {
    if (!renderPending) { return; }
    renderPending = false;
    if (renderRaf !== null) { cancelAnimationFrame(renderRaf); renderRaf = null; }
    if (renderFallback !== null) { clearTimeout(renderFallback); renderFallback = null; }
  }
  function renderSoon() {
    if (renderPending) { return; }
    renderPending = true;
    renderRaf = requestAnimationFrame(runScheduledRender);
    renderFallback = setTimeout(runScheduledRender, 120);
  }
  function runScheduledRender(frameTs) {
    if (!renderPending) { return; }
    cancelPendingRender();
    renderAll(frameTs);
  }
  // DS-148: when the tab becomes visible again, run the pending render at once
  // instead of waiting out the hidden-tab timer fallback (rAF is throttled
  // while hidden), so the coalesced mutations paint in the first visible frame.
  document.addEventListener("visibilitychange", function () {
    if (document.visibilityState === "visible" && renderPending) { runScheduledRender(); }
  });

  // DS-126: every /devices event (connect/disconnect/slot-change/serial-change on
  // replug — the old serial goes `disconnected`, the new serial may land on a new
  // slot) re-solves and re-renders immediately, no debounce: the map never keeps a
  // stale module. The off-deck strip lists disconnected units, the new serial is
  // placed at its slot by the same solver pass.
  var lastDevicesSig = null;
  function devicesSignature() {
    var devs = state.devices || {};
    return Object.keys(devs).sort().map(function (s) {
      var d = devs[s] || {};
      // DS-156: placement + reason are part of the signature, so a placement-only
      // change (moved/orientation re-solve) re-renders even when kind/slot/connection
      // look unchanged
      var pl = d.placement === undefined ? "none" : JSON.stringify(d.placement);
      return s + ":" + (d.kind || "?") + "@" + (d.slot || "?") + ":" + (d.connection || "?") +
        ":p" + pl + ":r" + (d.placement_reason || "");
    }).join("|");
  }
  function syncDevicesBadge(flash) {
    var el = document.getElementById("devcount");
    if (!el) { return; }
    var devs = state.devices || {};
    el.textContent = "devices: " + Object.keys(devs).length;
    var sig = devicesSignature();
    if (sig !== lastDevicesSig) {
      lastDevicesSig = sig;
      if (flash) { el.classList.remove("flash"); void el.offsetWidth; el.classList.add("flash"); }
    }
  }
  function onDevicesEvent() {
    renderAll();
    syncDevicesBadge(true);
  }

  // DS-131: renderAll renders at most once per frame (see renderSoon) and each
  // sub-render skips when its own inputs did not change, so an event that does
  // not affect a panel costs no DOM work in it (e.g. /controls/panel/image
  // bursts no longer rebuild the deck SVG).
  function renderAll(frameTs) {
    cancelPendingRender();
    if (!marks["first-render"]) { mark("first-render"); } // DS-148
    window.__renderCount = (window.__renderCount || 0) + 1;
    var evs = pendingEventTimes; pendingEventTimes = [];
    setRev();
    renderDeck();
    renderControls();
    renderInspector();
    if (window.__latLog && evs.length) {
      var dom = performance.now();
      var entry = { evs: evs, dom: dom, paint: null };
      if (frameTs) {
        // rendered inside a rAF callback: these mutations paint in this frame
        entry.paint = Math.max(frameTs, dom);
        window.__latLog.push(entry);
      } else {
        // rendered from a ws task between frames: the next rAF frame paints it
        requestAnimationFrame(function () {
          entry.paint = performance.now();
          window.__latLog.push(entry);
        });
      }
    }
  }

  document.getElementById("cfg-connect").addEventListener("click", function () {
    var p = parseInt(document.getElementById("cfg-port").value, 10);
    var t = document.getElementById("cfg-token").value.trim();
    if (p) { port = p; }
    if (t) { token = t; }
    connect();
  });

  if (port && token) {
    if (!q.get("port")) { document.getElementById("cfg-port").value = port; }
    if (!q.get("token")) { document.getElementById("cfg-token").value = token; }
    connect();
  } else {
    if (port) { document.getElementById("cfg-port").value = port; }
    if (token) { document.getElementById("cfg-token").value = token; }
    document.getElementById("connect-panel").classList.remove("hidden");
  }
})();
