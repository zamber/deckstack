//! DS-149 — placement as a daemon-owned abstraction: the deck placement solver.
//!
//! The DS-122/DS-138 placement matrix (`assets/placement-matrix.json`, a generated copy of
//! `docs/discovery/salon-001/placement-matrix.json` — kept in sync by
//! `tools/gen_placement_matrix.py --sync-crate` / `--check`) maps every reportable
//! `"<kind>@<slot>"` to its connector cell `(col, row)` on the flat 6x4 grid plus the
//! absolute rotation(s). This module is the Rust port of `tools/placement_solver.py`
//! (connector-cell semantics, DS-124): `(col, row)` in the matrix is the module's
//! **outward connector cell** (the deck-edge corner); the footprint's top-left is derived
//! per kind footprint + rot via the cross-position corner-indicator rule.
//!
//! Rules (same as the python solver / `docs/contracts/placement.md`):
//! - flat base: grid 6 cols x 4 rows, `(0,0)` top-left facing the deck;
//! - vertical base (DS-137 camera-verified): grid 4x6, cell map `(c,r) -> (r, FLAT_COLS-1-c)`
//!   (the 4x6 render is the facing view rotated 90 deg CCW) and `rot -> (rot+90) % 360`;
//! - footprints at rot 0 (w x h cells): keys 4x3, knobs 2x2, dial 2x2, rollers 1x4, faders 2x4;
//! - a module may overhang the edge but keeps >= 1 cell on the base slab; overlaps are never
//!   allowed; one module per connector (duplicate slot -> unplaced);
//! - greedy largest-footprint-first with deterministic tie-breaks, plus the same bounded
//!   backtracking the python solver runs when the greedy pass leaves a module unplaced.
//!
//! `rot` is CCW-positive degrees on the orientation's grid; CW-positive render APIs (SVG/CSS
//! `rotate`) apply `-rot`.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use ds_protocol::Orientation;
use serde::Serialize;

use crate::slot::orientation_name;

/// The embedded placement matrix (generated; see module docs).
pub const MATRIX_JSON: &str = include_str!("../assets/placement-matrix.json");

/// Flat grid: 6 cols x 4 rows.
pub const FLAT_COLS: i32 = 6;
pub const FLAT_ROWS: i32 = 4;

/// Node cap of the backtracking pass (same as `BACKTRACK_NODE_CAP` in the python solver).
const BACKTRACK_NODE_CAP: u32 = 100_000;

const SQUARE_KINDS: [&str; 2] = ["knobs", "dial"];

/// rot-0 footprint (w, h) in cells, owner-measured (DS-122).
pub fn footprint(kind: &str) -> Option<(i32, i32)> {
    Some(match kind {
        "keys" => (4, 3),
        "knobs" => (2, 2),
        "dial" => (2, 2),
        "rollers" => (1, 4),
        "faders" => (2, 4),
        _ => return None,
    })
}

/// The grid of one base orientation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Grid {
    pub cols: i32,
    pub rows: i32,
}

/// A solved placement on the orientation's grid (serialized into `/devices/<serial>` and
/// the `deck/device/<serial>/placement` payload).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Placement {
    pub col: i32,
    pub row: i32,
    /// CCW-positive degrees on this grid; SVG/CSS consumers use `rotate(-rot)`.
    pub rot: i32,
    pub grid: Grid,
    /// `"horizontal"` | `"vertical"`.
    pub base: &'static str,
}

/// One input device for [`solve_deck`].
#[derive(Clone, Debug)]
pub struct DeviceView<'a> {
    pub serial: &'a str,
    pub kind: &'a str,
    pub slot: &'a str,
    pub connected: bool,
}

/// The solved placement of one device (`placement: None` + `reason` when unplaceable).
#[derive(Clone, Debug, Serialize)]
pub struct Solved<'a> {
    pub serial: &'a str,
    pub placement: Option<Placement>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub fn grid_dims(o: Orientation) -> Grid {
    match o {
        Orientation::Horizontal => Grid {
            cols: FLAT_COLS,
            rows: FLAT_ROWS,
        },
        // SALON-001 finding 1: vertical transposes the logical grid 6x4 -> 4x6.
        Orientation::Vertical => Grid {
            cols: FLAT_ROWS,
            rows: FLAT_COLS,
        },
    }
}

/// Flat-grid cell -> cell on the orientation's grid (DS-137 camera-verified vertical map:
/// the 4x6 render is the facing view rotated 90 deg CCW, so `(c,r) -> (r, FLAT_COLS-1-c)`).
pub fn map_cell(col: i32, row: i32, o: Orientation) -> (i32, i32) {
    match o {
        Orientation::Vertical => (row, FLAT_COLS - 1 - col),
        Orientation::Horizontal => (col, row),
    }
}

/// Rotation on the orientation's grid: the vertical render is the facing view rotated
/// 90 deg CCW, so content appears rotated by an extra +90 deg CCW (DS-137).
pub fn map_rot(rot: i32, o: Orientation) -> i32 {
    match o {
        Orientation::Vertical => (rot + 90) % 360,
        Orientation::Horizontal => rot,
    }
}

fn rotated_wh(kind: &str, rot: i32) -> (i32, i32) {
    let (w, h) = footprint(kind).expect("kind checked by the caller");
    if rot % 180 == 90 {
        (h, w)
    } else {
        (w, h)
    }
}

/// Corner indicator at rot 0 per kind (README reference table; DS-143: the indicator
/// sits at an OUTWARD corner of the connector cell, the plug at the diagonally opposite
/// center-nearest corner).
const I0: [(&str, usize); 5] = [
    ("keys", 0),  // TL
    ("knobs", 1), // TR
    ("faders", 1),
    ("rollers", 1),
    ("dial", 1),
];
/// CCW corner cycle under +90 deg: TL, TR, BR, BL indexed 0..3.
const CCW: [usize; 4] = [3, 0, 1, 2]; // TL->BL, TR->TL, BR->TR, BL->BR

fn i0_idx(kind: &str) -> usize {
    I0.iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, i)| *i)
        .unwrap_or(1)
}

/// Corner index after `rot//90` CCW steps.
fn rot_corner_idx(corner: usize, rot: i32) -> usize {
    let mut c = corner;
    for _ in 0..(rot / 90) {
        c = CCW[c];
    }
    c
}

/// Top-left cell + size of a module whose connector cell is `(cc, cr)` at rotation `rot`
/// on the `(cols, rows)` grid. Connector-cell semantics (DS-122/DS-143): `(cc, cr)` is the
/// module's outward (deck-edge) corner. A connector on a grid CORNER cell is unambiguous;
/// an EDGE-MIDDLE connector is ambiguous between the edge's two corners and the DS-143
/// cross-position rule picks: the corner indicator at rot 0 is TL for keys, TR for the
/// others, at rotation `rot` it sits at `rot_corner(I0, rot)` — if that corner keeps cells
/// on the base it is placed at the cell, otherwise the candidate keeping the most cells on
/// the base wins. Mirrors `top_left_from_connector` in tools/placement_solver.py.
fn top_left_from_connector(
    kind: &str,
    cc: i32,
    cr: i32,
    rot: i32,
    cols: i32,
    rows: i32,
) -> (i32, i32, i32, i32) {
    let (w, h) = rotated_wh(kind, rot);
    // corners: TL, TR, BR, BL
    let corners = [(0, 0), (w - 1, 0), (w - 1, h - 1), (0, h - 1)];
    let on_left = cc <= 0;
    let on_right = cc >= cols - 1;
    let on_top = cr <= 0;
    let on_bottom = cr >= rows - 1;
    let on_base = |i: usize| -> i32 {
        let off = corners[i];
        let (c0, r0) = (cc - off.0, cr - off.1);
        let mut n = 0;
        for x in 0..w {
            for y in 0..h {
                if (0..cols).contains(&(c0 + x)) && (0..rows).contains(&(r0 + y)) {
                    n += 1;
                }
            }
        }
        n
    };
    let idx = if on_top && on_left {
        0
    } else if on_top && on_right {
        1
    } else if on_bottom && on_right {
        2
    } else if on_bottom && on_left {
        3
    } else {
        let cands: &[usize] = if on_top {
            &[0, 1]
        } else if on_bottom {
            &[2, 3]
        } else if on_left {
            &[0, 3]
        } else {
            &[1, 2]
        };
        let idx_ind = rot_corner_idx(i0_idx(kind), rot);
        if on_base(idx_ind) > 0 {
            idx_ind // DS-143: the indicator corner sits at the connector cell
        } else {
            // first maximum wins (python max semantics)
            let mut best = cands[0];
            for &i in cands {
                if on_base(i) > on_base(best) {
                    best = i;
                }
            }
            best
        }
    };
    let off = corners[idx];
    (cc - off.0, cr - off.1, w, h)
}

struct MatrixEntry {
    col: i32,
    row: i32,
    rots: Vec<i32>,
    entry_rots: Vec<i32>,
}

fn matrix() -> &'static HashMap<(String, String), MatrixEntry> {
    static M: OnceLock<HashMap<(String, String), MatrixEntry>> = OnceLock::new();
    M.get_or_init(|| {
        let v: serde_json::Value =
            serde_json::from_str(MATRIX_JSON).expect("embedded placement matrix is valid JSON");
        let mut out = HashMap::new();
        for (k, e) in v.as_object().expect("matrix is an object") {
            let Some((kind, slot)) = k.split_once('@') else {
                continue;
            };
            let col = e["col"].as_i64().expect("col") as i32;
            let row = e["row"].as_i64().expect("row") as i32;
            let entry_rots: Vec<i32> =
                if let Some(rs) = e.get("rotations").and_then(|r| r.as_array()) {
                    rs.iter().map(|r| r.as_i64().expect("rot") as i32).collect()
                } else {
                    vec![e.get("rot").and_then(|r| r.as_i64()).unwrap_or(0) as i32]
                };
            let rots = if SQUARE_KINDS.contains(&kind) {
                // square 2x2 modules may rotate in place: all 4 rotations are candidates
                vec![0, 90, 180, 270]
            } else {
                entry_rots.clone()
            };
            out.insert(
                (kind.to_string(), slot.to_string()),
                MatrixEntry {
                    col,
                    row,
                    rots,
                    entry_rots,
                },
            );
        }
        out
    })
}

/// One candidate placement. `pref` is the DS-143 matrix-listed-rotation preference
/// (0 when the flat rot is one of the entry's listed rotations, else 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Cand {
    col: i32,
    row: i32,
    rot: i32,
    w: i32,
    h: i32,
    pref: i32,
}

impl Cand {
    fn cells(&self) -> HashSet<(i32, i32)> {
        let mut s = HashSet::new();
        for i in 0..self.w {
            for j in 0..self.h {
                s.insert((self.col + i, self.row + j));
            }
        }
        s
    }
}

/// Expand the matrix entry `"<kind>@<slot>"` into candidate placements on the orientation's
/// grid (connector-cell semantics; vertical maps cell + rot per DS-137).
fn candidates_for(kind: &str, slot: &str, o: Orientation) -> Vec<Cand> {
    let Some(e) = matrix().get(&(kind.to_string(), slot.to_string())) else {
        return Vec::new();
    };
    let g = grid_dims(o);
    let (cc, cr) = map_cell(e.col, e.row, o);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for &r in &e.rots {
        let vrot = map_rot(r, o);
        let (c, rr, w, h) = top_left_from_connector(kind, cc, cr, vrot, g.cols, g.rows);
        if seen.insert((c, rr, vrot)) {
            // DS-143: prefer the matrix-listed rotation among in-place candidates
            // (square 2x2 modules expand all four; the matrix rot is the physical one)
            let pref = if e.entry_rots.contains(&r) { 0 } else { 1 };
            out.push(Cand {
                col: c,
                row: rr,
                rot: vrot,
                w,
                h,
                pref,
            });
        }
    }
    out
}

fn on_base_count(c: &Cand, g: Grid) -> usize {
    c.cells()
        .iter()
        .filter(|(col, row)| (0..g.cols).contains(col) && (0..g.rows).contains(row))
        .count()
}

/// Cross-position rule: the connector cell of a candidate is the on-base corner nearest the
/// deck center (the corner indicator sits diagonally across from the connector).
fn connector_cell(c: &Cand, g: Grid) -> (i32, i32) {
    let center = ((g.cols - 1) as f64 / 2.0, (g.rows - 1) as f64 / 2.0);
    let corners = [
        (c.col, c.row),
        (c.col + c.w - 1, c.row),
        (c.col, c.row + c.h - 1),
        (c.col + c.w - 1, c.row + c.h - 1),
    ];
    let on = c.cells();
    let pool: Vec<(i32, i32)> = corners
        .iter()
        .copied()
        .filter(|p| on.contains(p) && (0..g.cols).contains(&p.0) && (0..g.rows).contains(&p.1))
        .collect();
    let pool = if pool.is_empty() {
        on.iter()
            .copied()
            .filter(|p| (0..g.cols).contains(&p.0) && (0..g.rows).contains(&p.1))
            .collect::<Vec<_>>()
    } else {
        pool
    };
    let mut best = pool[0];
    let mut best_key = (f64::INFINITY, best.0, best.1);
    for p in pool {
        let d2 = (p.0 as f64 - center.0).powi(2) + (p.1 as f64 - center.1).powi(2);
        let key = (d2, p.0, p.1);
        if key < best_key {
            best_key = key;
            best = p;
        }
    }
    best
}

/// Deterministic candidate ranking: DS-143 matrix-listed rotation first (the physical
/// anchor), then base-orientation bias, then the cross-position rule (connector cell
/// nearest the deck center), then coordinates/rotation for a total order.
fn bias_key(c: &Cand, g: Grid, o: Orientation) -> (i32, i32, f64, i32, i32, i32) {
    let center = ((g.cols - 1) as f64 / 2.0, (g.rows - 1) as f64 / 2.0);
    let cc = connector_cell(c, g);
    let dist2 = (cc.0 as f64 - center.0).powi(2) + (cc.1 as f64 - center.1).powi(2);
    let orient_rank = if (o == Orientation::Horizontal) == (c.rot % 180 == 0) {
        0
    } else {
        1
    };
    (c.pref, orient_rank, dist2, c.col, c.row, c.rot)
}

/// Solve the whole deck: one [`Solved`] per input device, in input order. Deterministic:
/// same input -> same output. Greedy largest-footprint-first with the tie-breaks above,
/// then the same bounded backtracking as `tools/placement_solver.py` (replacing the greedy
/// result only when it places strictly more devices).
pub fn solve_deck<'a>(devices: &[DeviceView<'a>], orientation: Orientation) -> Vec<Solved<'a>> {
    let g = grid_dims(orientation);
    let n = devices.len();
    let mut results: Vec<Solved> = devices
        .iter()
        .map(|d| Solved {
            serial: d.serial,
            placement: None,
            reason: if d.connected {
                None
            } else {
                Some("disconnected".to_string())
            },
        })
        .collect();

    // largest footprint first; ties by kind then slot (deterministic total order);
    // disconnected devices are never placed
    let mut order: Vec<usize> = (0..n).filter(|&i| devices[i].connected).collect();
    order.sort_by(|&a, &b| {
        let fa = footprint(devices[a].kind).map(|(w, h)| w * h).unwrap_or(0);
        let fb = footprint(devices[b].kind).map(|(w, h)| w * h).unwrap_or(0);
        fb.cmp(&fa)
            .then(devices[a].kind.cmp(devices[b].kind))
            .then(devices[a].slot.cmp(devices[b].slot))
            .then(devices[a].serial.cmp(devices[b].serial))
    });

    // greedy pass
    let mut occupied: HashSet<(i32, i32)> = HashSet::new();
    let mut used_slots: HashMap<String, String> = HashMap::new();
    for &i in &order {
        let d = &devices[i];
        if footprint(d.kind).is_none() {
            results[i].reason = Some(format!("unknown module kind {:?}", d.kind));
            continue;
        }
        if let Some(prev) = used_slots.get(d.slot) {
            results[i].reason = Some(format!("connector {} already taken by {}", d.slot, prev));
            continue;
        }
        let cands = candidates_for(d.kind, d.slot, orientation);
        if cands.is_empty() {
            results[i].reason = Some(format!("no matrix entry for {}@{}", d.kind, d.slot));
            continue;
        }
        let valid: Vec<Cand> = cands
            .iter()
            .copied()
            .filter(|c| on_base_count(c, g) >= 1 && c.cells().is_disjoint(&occupied))
            .collect();
        if valid.is_empty() {
            let n_overlap = cands
                .iter()
                .filter(|c| on_base_count(c, g) >= 1 && !c.cells().is_disjoint(&occupied))
                .count();
            results[i].reason = Some(if n_overlap > 0 {
                format!(
                    "no free candidate: all {} candidate(s) for {}@{} overlap placed modules",
                    cands.len(),
                    d.kind,
                    d.slot
                )
            } else {
                format!(
                    "no candidate keeps >= 1 cell on the {}x{} base",
                    g.cols, g.rows
                )
            });
            continue;
        }
        let best = *valid
            .iter()
            .min_by(|a, b| {
                bias_key(a, g, orientation)
                    .partial_cmp(&bias_key(b, g, orientation))
                    .expect("no NaN in bias keys")
            })
            .expect("valid non-empty");
        occupied.extend(best.cells());
        used_slots.insert(d.slot.to_string(), format!("{}@{}", d.kind, d.slot));
        results[i].placement = Some(Placement {
            col: best.col,
            row: best.row,
            rot: best.rot,
            grid: g,
            base: orientation_name(orientation),
        });
    }

    // bounded backtracking, only if the greedy pass left a connected device unplaced;
    // replaces the greedy result only when it places strictly more devices (same as the
    // python solver)
    if results
        .iter()
        .zip(devices.iter())
        .any(|(r, d)| d.connected && r.placement.is_none())
    {
        if let Some(alt) = backtrack(devices, &order, orientation, g) {
            let greedy_placed = results.iter().filter(|r| r.placement.is_some()).count();
            let alt_placed = alt.iter().filter(|r| r.placement.is_some()).count();
            if alt_placed > greedy_placed {
                results = alt;
            }
        }
    }
    results
}

/// Bounded DFS over the same candidate sets in the same bias order; returns the first
/// assignment placing the maximum number of devices (or None if the node cap is hit).
/// Worst case (C+1)^n nodes with C <= 4 rotations per slot — same as the python solver.
struct Backtrack<'s, 'a> {
    devices: &'s [DeviceView<'a>],
    order: Vec<usize>,
    orientation: Orientation,
    g: Grid,
    occupied: HashSet<(i32, i32)>,
    used_slots: HashMap<String, String>,
    assign: Vec<Solved<'a>>,
    count: i32,
    best_count: i32,
    best_assign: Option<Vec<Solved<'a>>>,
    nodes: u32,
}

impl<'s, 'a> Backtrack<'s, 'a> {
    fn new(
        devices: &'s [DeviceView<'a>],
        order: &[usize],
        orientation: Orientation,
        g: Grid,
    ) -> Self {
        let assign = devices
            .iter()
            .map(|d| Solved {
                serial: d.serial,
                placement: None,
                reason: if d.connected {
                    None
                } else {
                    Some("disconnected".to_string())
                },
            })
            .collect();
        Self {
            devices,
            order: order.to_vec(),
            orientation,
            g,
            occupied: HashSet::new(),
            used_slots: HashMap::new(),
            assign,
            count: 0,
            best_count: -1,
            best_assign: None,
            nodes: 0,
        }
    }

    fn rec(&mut self, k: usize) {
        self.nodes += 1;
        if self.nodes > BACKTRACK_NODE_CAP {
            return;
        }
        if self.count + (self.devices.len() - k) as i32 <= self.best_count {
            return;
        }
        if k == self.devices.len() {
            self.best_count = self.count;
            self.best_assign = Some(self.assign.clone());
            return;
        }
        let i = self.order[k];
        let d = &self.devices[i];
        if let Some(prev) = self.used_slots.get(d.slot) {
            self.assign[i].reason = Some(format!("connector {} already taken by {}", d.slot, prev));
            self.rec(k + 1);
            return;
        }
        let cands = candidates_for(d.kind, d.slot, self.orientation);
        if cands.is_empty() || footprint(d.kind).is_none() {
            self.assign[i].reason = Some(if cands.is_empty() {
                format!("no matrix entry for {}@{}", d.kind, d.slot)
            } else {
                format!("unknown module kind {:?}", d.kind)
            });
            self.rec(k + 1);
            return;
        }
        let mut valid: Vec<Cand> = cands
            .iter()
            .copied()
            .filter(|c| on_base_count(c, self.g) >= 1 && c.cells().is_disjoint(&self.occupied))
            .collect();
        valid.sort_by(|a, b| {
            bias_key(a, self.g, self.orientation)
                .partial_cmp(&bias_key(b, self.g, self.orientation))
                .expect("no NaN in bias keys")
        });
        for c in valid {
            self.assign[i].placement = Some(Placement {
                col: c.col,
                row: c.row,
                rot: c.rot,
                grid: self.g,
                base: orientation_name(self.orientation),
            });
            self.assign[i].reason = None;
            let cells = c.cells();
            self.occupied.extend(cells.iter().copied());
            self.used_slots
                .insert(d.slot.to_string(), format!("{}@{}", d.kind, d.slot));
            self.count += 1;
            self.rec(k + 1);
            self.count -= 1;
            for cell in cells {
                self.occupied.remove(&cell);
            }
            self.used_slots.remove(d.slot);
            self.assign[i].placement = None;
        }
        self.assign[i].reason = Some("backtrack: no candidate fits".to_string());
        self.rec(k + 1);
    }
}

fn backtrack<'a>(
    devices: &[DeviceView<'a>],
    order: &[usize],
    orientation: Orientation,
    g: Grid,
) -> Option<Vec<Solved<'a>>> {
    let mut bt = Backtrack::new(devices, order, orientation, g);
    bt.rec(0);
    if bt.nodes <= BACKTRACK_NODE_CAP {
        bt.best_assign
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds_protocol::Orientation::{Horizontal, Vertical};

    fn dev<'a>(serial: &'a str, kind: &'a str, slot: &'a str) -> DeviceView<'a> {
        DeviceView {
            serial,
            kind,
            slot,
            connected: true,
        }
    }

    fn one<'a>(kind: &'a str, slot: &'a str, o: Orientation) -> Solved<'a> {
        let d = dev("s", kind, slot);
        solve_deck(&[d], o).into_iter().next().unwrap()
    }

    fn pl(r: &Solved) -> (i32, i32, i32) {
        let p = r.placement.expect("placed");
        (p.col, p.row, p.rot)
    }

    #[test]
    fn matrix_is_embedded_and_parseable() {
        let m = matrix();
        assert!(
            m.len() >= 135,
            "matrix covers all (kind, slot) pairs: {}",
            m.len()
        );
        let e = &m[&("knobs".to_string(), "1-2-3".to_string())];
        assert_eq!((e.col, e.row), (0, 0));
        assert_eq!(e.rots, vec![0, 90, 180, 270]); // square 2x2 free-rotates
    }

    #[test]
    fn vertical_mapping_is_the_camera_verified_ds137_one() {
        // DS-137 live-deck anchors: facing-view dial@1-2-3 (0,0) renders at (0,5),
        // knobs@4-4 (0,3) renders at (3,5)
        assert_eq!(map_cell(0, 0, Vertical), (0, 5));
        assert_eq!(map_cell(0, 3, Vertical), (3, 5));
        assert_eq!(map_cell(5, 3, Vertical), (3, 0));
        assert_eq!(map_rot(0, Vertical), 90);
        assert_eq!(map_rot(270, Vertical), 0);
        assert_eq!(map_cell(2, 1, Horizontal), (2, 1));
        assert_eq!(map_rot(90, Horizontal), 90);
        assert_eq!(grid_dims(Horizontal), Grid { cols: 6, rows: 4 });
        assert_eq!(grid_dims(Vertical), Grid { cols: 4, rows: 6 });
    }

    #[test]
    fn reference_set_flat_and_vertical() {
        // the vdev reference set (crates/ds-vdev reference_slot), full matrix,
        // connector semantics — expected values cross-checked against
        // tools/placement_solver.py on the same matrix
        let ref_set = [
            ("knobs", "1-2-3"),
            ("keys", "2-3"),
            ("faders", "1-1-3"),
            ("rollers", "3-3"),
            ("dial", "1-3-4"),
        ];
        for (o, keys_exp, faders_exp) in [
            (Horizontal, (0, 0, 90), (4, 0, 180)),
            (Vertical, (0, 3, 180), (0, 0, 270)),
        ] {
            let serials = ["s0", "s1", "s2", "s3", "s4"];
            let devs: Vec<DeviceView> = ref_set
                .iter()
                .zip(serials.iter())
                .map(|((k, s), sn)| dev(sn, k, s))
                .collect();
            let res = solve_deck(&devs, o);
            assert_eq!(pl(&res[1]), keys_exp, "keys@2-3 {:?}", o);
            assert_eq!(pl(&res[2]), faders_exp, "faders@1-1-3 {:?}", o);
            // 12 + 8 + 4 + 4 + 4 = 32 footprint cells > 24: not everything fits; the rest is
            // unplaced with an overlap reason, and nothing overlaps
            assert_eq!(res.iter().filter(|r| r.placement.is_some()).count(), 2);
            let mut occ: HashSet<(i32, i32)> = HashSet::new();
            for (r, (kind, _)) in res.iter().zip(ref_set.iter()) {
                if let Some(p) = r.placement {
                    let (w, h) = rotated_wh(kind, p.rot);
                    let c = Cand {
                        col: p.col,
                        row: p.row,
                        rot: p.rot,
                        w,
                        h,
                        pref: 0,
                    };
                    assert!(on_base_count(&c, p.grid) >= 1);
                    for cell in c.cells() {
                        assert!(occ.insert(cell), "overlap at {cell:?} ({:?})", o);
                    }
                } else {
                    assert!(r.reason.as_ref().unwrap().contains("overlap"), "{r:?}");
                }
            }
        }
    }

    #[test]
    fn single_module_anchors_flat_and_vertical() {
        // cross-checked against tools/placement_solver.py (full matrix, connector semantics)
        type Case = (&'static str, &'static str, (i32, i32, i32), (i32, i32, i32));
        let cases: &[Case] = &[
            ("knobs", "1-2-3", (0, 0, 0), (0, 4, 90)),
            ("dial", "1-2-3", (0, 0, 0), (0, 4, 90)),
            ("knobs", "4-4", (0, 2, 180), (2, 4, 270)),
            ("keys", "2-2", (0, 0, 0), (0, 2, 90)),
            ("keys", "3-1", (3, -3, 90), (-3, 0, 180)),
            ("knobs", "1-1-1", (3, 0, 90), (0, 1, 180)),
            ("faders", "2-4", (3, 0, 90), (0, -1, 180)),
        ];
        for (kind, slot, flat, vert) in cases {
            let r = one(kind, slot, Horizontal);
            assert_eq!(pl(&r), *flat, "{kind}@{slot} horizontal");
            assert_eq!(r.placement.unwrap().grid, Grid { cols: 6, rows: 4 });
            assert_eq!(r.placement.unwrap().base, "horizontal");
            let r = one(kind, slot, Vertical);
            assert_eq!(pl(&r), *vert, "{kind}@{slot} vertical");
            assert_eq!(r.placement.unwrap().grid, Grid { cols: 4, rows: 6 });
            assert_eq!(r.placement.unwrap().base, "vertical");
        }
    }

    #[test]
    fn rollers_4_2_camera_pin() {
        // DS-146 camera pin: rollers@4-2 fully on the bottom row, cells (2,3)-(5,3) ->
        // top-left (2,3) rot 90 on the flat grid
        let r = one("rollers", "4-2", Horizontal);
        assert_eq!(pl(&r), (2, 3, 90));
        let p = r.placement.unwrap();
        let (w, h) = rotated_wh("rollers", p.rot);
        let c = Cand {
            col: p.col,
            row: p.row,
            rot: p.rot,
            w,
            h,
            pref: 0,
        };
        assert_eq!(c.cells().len(), 4);
        assert!(
            on_base_count(&c, p.grid) == 4,
            "fully on-base: {:?}",
            c.cells()
        );
        let r = one("rollers", "4-2", Vertical);
        assert_eq!(pl(&r), (3, 0, 180));
    }

    #[test]
    fn duplicate_slot_is_rejected() {
        let devs = [dev("a", "faders", "1-1-3"), dev("b", "dial", "1-1-3")];
        let res = solve_deck(&devs, Horizontal);
        assert_eq!(pl(&res[0]), (4, 0, 180));
        assert!(res[1].placement.is_none());
        assert_eq!(
            res[1].reason.as_deref(),
            Some("connector 1-1-3 already taken by faders@1-1-3")
        );
    }

    #[test]
    fn disconnected_device_is_null_with_reason() {
        let d = DeviceView {
            serial: "s",
            kind: "keys",
            slot: "2-3",
            connected: false,
        };
        let r = solve_deck(&[d], Horizontal).into_iter().next().unwrap();
        assert!(r.placement.is_none());
        assert_eq!(r.reason.as_deref(), Some("disconnected"));
    }

    #[test]
    fn unknown_slot_and_kind_are_unplaced_with_reason() {
        let r = one("keys", "9-9", Horizontal);
        assert!(r.placement.is_none());
        assert_eq!(r.reason.as_deref(), Some("no matrix entry for keys@9-9"));
        let r = one("flux", "1-2-3", Horizontal);
        assert!(r.placement.is_none());
        assert!(r.reason.as_deref().unwrap().contains("unknown module kind"));
    }

    #[test]
    fn overhang_rule_at_least_one_cell_on_base() {
        // keys@3-1 flat: footprint 3x4 at (3,-3) -> 3 cells on the 6x4 base (overhang allowed)
        let r = one("keys", "3-1", Horizontal);
        let p = r.placement.unwrap();
        let (w, h) = rotated_wh("keys", p.rot);
        let c = Cand {
            col: p.col,
            row: p.row,
            rot: p.rot,
            w,
            h,
            pref: 0,
        };
        assert_eq!(on_base_count(&c, p.grid), 3);
        // a candidate fully off the base is never produced: faders@2-4 vertical hangs off
        // the top but keeps cells on the 4x6 grid
        let r = one("faders", "2-4", Vertical);
        let p = r.placement.unwrap();
        let (w, h) = rotated_wh("faders", p.rot);
        let c = Cand {
            col: p.col,
            row: p.row,
            rot: p.rot,
            w,
            h,
            pref: 0,
        };
        assert!(on_base_count(&c, p.grid) >= 1);
    }

    #[test]
    fn square_modules_rotate_in_place() {
        // knobs 2x2 at its connector generates all 4 in-place rotations as candidates
        let cands = candidates_for("knobs", "1-2-3", Horizontal);
        let mut rots: Vec<i32> = cands.iter().map(|c| c.rot).collect();
        rots.sort();
        assert_eq!(rots, vec![0, 90, 180, 270]);
        assert!(cands.iter().all(|c| (c.col, c.row) == (0, 0)));
        // orientation bias picks rot0 horizontal / rot90 vertical
        assert_eq!(pl(&one("knobs", "1-2-3", Horizontal)), (0, 0, 0));
        assert_eq!(pl(&one("knobs", "1-2-3", Vertical)), (0, 4, 90));
    }

    #[test]
    fn placement_serializes_to_the_ds149_shape() {
        let r = one("dial", "1-2-3", Vertical);
        let v = serde_json::to_value(r.placement.unwrap()).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "col": 0, "row": 4, "rot": 90,
                "grid": {"cols": 4, "rows": 6},
                "base": "vertical",
            })
        );
    }

    #[test]
    fn deterministic_same_input_same_output() {
        let devs = [
            dev("a", "keys", "2-3"),
            dev("b", "knobs", "1-2-3"),
            dev("c", "faders", "1-1-3"),
            dev("d", "dial", "1-3-4"),
        ];
        let devs: Vec<DeviceView> = devs.to_vec();
        let r1 = solve_deck(&devs, Horizontal);
        let r2 = solve_deck(&devs, Horizontal);
        assert_eq!(
            serde_json::to_value(&r1).unwrap(),
            serde_json::to_value(&r2).unwrap()
        );
        // input order does not matter for the per-device placements
        let mut devs_rev = devs.clone();
        devs_rev.reverse();
        let r3 = solve_deck(&devs_rev, Horizontal);
        fn to_map<'a>(rs: &[Solved<'a>]) -> HashMap<&'a str, String> {
            rs.iter()
                .map(|s| {
                    let v = match s.placement {
                        Some(p) => format!("{},{},{}", p.col, p.row, p.rot),
                        None => format!("null:{}", s.reason.clone().unwrap_or_default()),
                    };
                    (s.serial, v)
                })
                .collect()
        }
        assert_eq!(to_map(&r1), to_map(&r3));
    }

    #[test]
    fn deterministic_duplicate_slot_tie_break_by_serial() {
        // DS-157: two modules claiming the same connector (replug flap) tie on
        // footprint+kind+slot; the serial tie-break must make the outcome independent
        // of input order (HashMap iteration at the daemon call site).
        let devs = vec![
            dev("bbb", "knobs", "1-2-3"),
            dev("aaa", "knobs", "1-2-3"),
            dev("k", "keys", "2-3"),
        ];
        let mut rev = devs.clone();
        rev.reverse();
        let a = solve_deck(&devs, Horizontal);
        let b = solve_deck(&rev, Horizontal);
        fn to_map<'x>(rs: &[Solved<'x>]) -> HashMap<&'x str, String> {
            rs.iter()
                .map(|s| {
                    let v = match s.placement {
                        Some(p) => format!("{},{},{}", p.col, p.row, p.rot),
                        None => format!("null:{}", s.reason.clone().unwrap_or_default()),
                    };
                    (s.serial, v)
                })
                .collect()
        }
        assert_eq!(to_map(&a), to_map(&b));
        // matches the python golden solver: keys@2-3 occupies the cells that all
        // knobs@1-2-3 candidates need, so only keys is placed
        let placed = a.iter().filter(|s| s.placement.is_some()).count();
        assert_eq!(placed, 1);
    }
}
