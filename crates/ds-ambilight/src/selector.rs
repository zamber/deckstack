//! DS-159 selector engine: resolve **logical light selectors** against the LIVE
//! placement map (`/devices[].placement`, `deck/device/<serial>/placement` events)
//! into concrete control paths (`/controls/<kind>/<n>/led`, `/controls/base/led`,
//! `/controls/{keys/<n>,dial}/brightness`).
//!
//! Selector forms (config `assignments[].selector`):
//!
//! ```json
//! {"kind": "knobs", "slot": "1-2-3",
//!  "order": "by_distance_to:keys" | "by_grid_x" | "by_grid_y" |
//!           "by_distance_to_cell:[c,r]" | "by_distance_to:<slot>",
//!  "palette": "gradient" | {"colors": ["#ff8800", "#00ff88"]},
//!  "source_region": {"frame": "keys", "rect": [0,0,1,1], "mode": "band", "columns": 3}}
//! ```
//!
//! - `kind`: which module kind the assignment lights (`knobs`/`faders`/`rollers` →
//!   per-control LED rings/slots; `dial`/`keys` → screen backlight brightness paths;
//!   `base` → `/controls/base/led`, placement-independent).
//! - `slot` pins the exact connector ("1-2-3"); without it every connected module of
//!   the kind is selected. A reseat therefore remaps automatically; a stale serial
//!   (disconnected) drops out because only `connection == "connected"` with a solved
//!   `placement` is a candidate, and one module per connector is enforced by the
//!   daemon (duplicate-slot candidates are rejected here too).
//! - `order` sorts the resolved targets: by grid x/y of each control's cell, or by
//!   distance of that cell to another module's centre (`by_distance_to:<kind>`), to a
//!   connector cell (`by_distance_to:<slot>`), or to an explicit cell.
//! - `palette` assigns colours across the ordered targets: `"gradient"` ramps the
//!   source colour's brightness 35%..100% along the list; `{"colors": […]}` cycles the
//!   given colours. Without a palette, average/dominant paint all targets the same and
//!   band mode requires `columns ==` target count.
//!
//! Resolution errors (no such module/slot, unplaced module, band/count mismatch) make
//! the assignment **unresolved**: it is logged and writes nothing that tick.

use crate::color::{parse_hex, Rgb};
use crate::placement::{DeviceEntry, PlacementMap};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::str::FromStr;

/// The module kind a selector lights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SelKind {
    Knobs,
    Faders,
    Rollers,
    Dial,
    Keys,
    /// The base MCU slab LED — placement-independent (`/controls/base/led`).
    Base,
}

impl SelKind {
    pub fn name(self) -> &'static str {
        match self {
            SelKind::Knobs => "knobs",
            SelKind::Faders => "faders",
            SelKind::Rollers => "rollers",
            SelKind::Dial => "dial",
            SelKind::Keys => "keys",
            SelKind::Base => "m0-base",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Some(match s {
            "knobs" => SelKind::Knobs,
            "faders" => SelKind::Faders,
            "rollers" => SelKind::Rollers,
            "dial" => SelKind::Dial,
            "keys" => SelKind::Keys,
            "base" | "m0-base" => SelKind::Base,
            _ => return None,
        })
    }

    /// How many controls one module of this kind exposes.
    pub fn control_count(self) -> usize {
        match self {
            SelKind::Knobs => 3,
            SelKind::Faders => 5,
            SelKind::Rollers => 2,
            SelKind::Keys => 15,
            SelKind::Dial => 1,
            SelKind::Base => 1,
        }
    }

    /// Columns of the module-local control grid (keys panel is 5×3 windows).
    fn local_cols(self) -> usize {
        match self {
            SelKind::Keys => 5,
            SelKind::Knobs => 3,
            SelKind::Faders => 5,
            SelKind::Rollers => 2,
            SelKind::Dial | SelKind::Base => 1,
        }
    }

    /// Footprint in grid cells at rot 0 (`docs/contracts/placement.md` §3).
    pub fn footprint_cells(self) -> (f64, f64) {
        match self {
            SelKind::Keys => (4.0, 3.0),
            SelKind::Knobs | SelKind::Dial => (2.0, 2.0),
            SelKind::Rollers => (1.0, 4.0),
            SelKind::Faders => (2.0, 4.0),
            SelKind::Base => (0.0, 0.0),
        }
    }

    /// The control path for control `index` of this kind.
    pub fn path(self, index: usize) -> String {
        match self {
            SelKind::Base => "/controls/base/led".to_string(),
            SelKind::Knobs => format!("/controls/knobs/{index}/led"),
            SelKind::Faders => format!("/controls/faders/{index}/led"),
            SelKind::Rollers => format!("/controls/rollers/{index}/led"),
            SelKind::Dial => "/controls/dial/brightness".to_string(),
            SelKind::Keys => format!("/controls/keys/{index}/brightness"),
        }
    }

    /// Whether this kind's paths are LED paths (vs screen-backlight brightness paths).
    pub fn is_led(self) -> bool {
        !matches!(self, SelKind::Dial | SelKind::Keys)
    }
}

/// Target ordering (`order` field of a selector).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    /// Distance of each control's cell to the centre of the placed module of `kind`.
    ByDistanceToKind(SelKind),
    /// Distance to the connector cell of the module seated at `slot`.
    ByDistanceToSlot(String),
    /// Distance to an explicit grid cell `[c, r]`.
    ByDistanceToCell(i64, i64),
    ByGridX,
    ByGridY,
}

impl FromStr for Order {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "by_grid_x" | "by_grid_x_bands" => Ok(Order::ByGridX), // DS-181: bands alias
            "by_grid_y" => Ok(Order::ByGridY),
            _ => {
                if let Some(rest) = s.strip_prefix("by_distance_to_cell:") {
                    let inner = rest
                        .strip_prefix('[')
                        .and_then(|r| r.strip_suffix(']'))
                        .ok_or_else(|| {
                            format!("bad order {s:?} (want by_distance_to_cell:[c,r])")
                        })?;
                    let mut it = inner.split(',');
                    let c = it
                        .next()
                        .and_then(|v| v.trim().parse::<i64>().ok())
                        .ok_or_else(|| format!("bad cell in {s:?}"))?;
                    let r = it
                        .next()
                        .and_then(|v| v.trim().parse::<i64>().ok())
                        .ok_or_else(|| format!("bad cell in {s:?}"))?;
                    if it.next().is_some() {
                        return Err(format!("bad cell in {s:?}"));
                    }
                    Ok(Order::ByDistanceToCell(c, r))
                } else if let Some(rest) = s.strip_prefix("by_distance_to:") {
                    if let Some(k) = SelKind::from_name(rest) {
                        Ok(Order::ByDistanceToKind(k))
                    } else if rest.chars().all(|c| c.is_ascii_digit() || c == '-')
                        && !rest.is_empty()
                    {
                        Ok(Order::ByDistanceToSlot(rest.to_string()))
                    } else {
                        Err(format!(
                            "bad order {s:?} (by_distance_to:<kind|slot> — kinds: knobs faders rollers dial keys base)"
                        ))
                    }
                } else {
                    Err(format!("bad order {s:?}"))
                }
            }
        }
    }
}

impl Serialize for Order {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Order {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Order::from_str(&s).map_err(serde::de::Error::custom)
    }
}

impl std::fmt::Display for Order {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Order::ByDistanceToKind(k) => write!(f, "by_distance_to:{}", k.name()),
            Order::ByDistanceToSlot(s) => write!(f, "by_distance_to:{s}"),
            Order::ByDistanceToCell(c, r) => write!(f, "by_distance_to_cell:[{c},{r}]"),
            Order::ByGridX => write!(f, "by_grid_x"),
            Order::ByGridY => write!(f, "by_grid_y"),
        }
    }
}

/// Colour palette assigned across the ordered targets. Wire form: the string
/// `"gradient"` or `{"colors": ["#rrggbb", …]}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Palette {
    /// Ramp the source colour's brightness 35%..100% along the ordered targets.
    Gradient,
    /// Cycle these `#rrggbb` colours across the ordered targets.
    Colors { colors: Vec<String> },
}

impl Serialize for Palette {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Palette::Gradient => s.serialize_str("gradient"),
            Palette::Colors { colors } => {
                let mut m = s.serialize_map(Some(1))?;
                m.serialize_entry("colors", colors)?;
                m.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Palette {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        match &v {
            Value::String(s) if s == "gradient" => Ok(Palette::Gradient),
            Value::Object(o) => {
                let colors = o.get("colors").and_then(Value::as_array).ok_or_else(|| {
                    serde::de::Error::custom("palette object needs a colors array")
                })?;
                let colors = colors
                    .iter()
                    .map(|c| c.as_str().unwrap_or_default().to_string())
                    .collect();
                Ok(Palette::Colors { colors })
            }
            _ => Err(serde::de::Error::custom(
                "palette must be \"gradient\" or {\"colors\": […]}",
            )),
        }
    }
}

/// The frame region a selector's colours come from (overrides the assignment's own
/// frame/rect/mode/columns/brightness when present).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SourceRegion {
    pub frame: String,
    #[serde(default = "default_full")]
    pub rect: [f64; 4],
    #[serde(default)]
    pub mode: crate::config::RegionMode,
    #[serde(default = "default_one")]
    pub columns: usize,
    #[serde(default)]
    pub brightness: crate::config::Brightness,
}

fn default_full() -> [f64; 4] {
    [0.0, 0.0, 1.0, 1.0]
}
fn default_one() -> usize {
    1
}

/// One logical light assignment target selector.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Selector {
    pub kind: SelKind,
    /// Pin the exact connector, e.g. `"1-2-3"`.
    #[serde(default)]
    pub slot: Option<String>,
    #[serde(default)]
    pub order: Option<Order>,
    #[serde(default)]
    pub palette: Option<Palette>,
    #[serde(default)]
    pub source_region: Option<SourceRegion>,
}

/// One resolved target: a concrete control path plus where it sits on the grid.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub serial: String,
    pub kind: SelKind,
    /// Control index within the module (0..control_count).
    pub index: usize,
    pub path: String,
    /// Grid cell of this control (module origin + rotated local cell).
    pub cell: (i64, i64),
    /// Grid origin (col,row) of the module — for the default reading order.
    pub origin: (i64, i64),
}

/// Local control grid cell of control `index`, rotated by `rot` (CCW-positive) inside
/// the module-local grid (`local_cols` × rows).
fn local_cell(kind: SelKind, index: usize, rot: u32) -> (i64, i64) {
    let cols = kind.local_cols() as i64;
    let count = kind.control_count() as i64;
    let rows = (count + cols - 1) / cols;
    let (x, y) = (index as i64 % cols, index as i64 / cols);
    match rot % 360 {
        90 => (rows - 1 - y, x),
        180 => (cols - 1 - x, rows - 1 - y),
        270 => (y, cols - 1 - x),
        _ => (x, y),
    }
}

/// Centre of a placed module's footprint on the grid.
fn module_center(kind: SelKind, p: &crate::placement::Placement) -> (f64, f64) {
    let (mut w, mut h) = kind.footprint_cells();
    if p.rot % 180 == 90 {
        std::mem::swap(&mut w, &mut h);
    }
    (p.col as f64 + w / 2.0, p.row as f64 + h / 2.0)
}

fn dist(a: (i64, i64), b: (f64, f64)) -> f64 {
    let dx = a.0 as f64 - b.0;
    let dy = a.1 as f64 - b.1;
    (dx * dx + dy * dy).sqrt()
}

/// Resolve a selector against the live placement map into ordered targets.
pub fn resolve(sel: &Selector, map: &PlacementMap) -> Result<Vec<Target>, String> {
    if sel.kind == SelKind::Base {
        if let Some(want) = &sel.slot {
            let base = map.base();
            match base {
                Some(b) if b.slot.as_deref() == Some(want.as_str()) => {}
                Some(b) => {
                    return Err(format!(
                        "base is at slot {:?}, not {want:?}",
                        b.slot.as_deref()
                    ))
                }
                None => return Err("no base module in /devices".into()),
            }
        }
        let serial = map.base().map(|b| b.serial.clone()).unwrap_or_default();
        return Ok(vec![Target {
            serial,
            kind: SelKind::Base,
            index: 0,
            path: SelKind::Base.path(0),
            cell: (0, 0),
            origin: (0, 0),
        }]);
    }
    let cands: Vec<&DeviceEntry> = map
        .devices
        .values()
        .filter(|d| d.kind == sel.kind.name())
        .filter(|d| d.connection == "connected")
        .filter(|d| d.placement.is_some())
        .filter(|d| {
            sel.slot
                .as_deref()
                .is_none_or(|s| d.slot.as_deref() == Some(s))
        })
        .collect();
    if cands.is_empty() {
        return Err(match &sel.slot {
            Some(s) => format!("no connected placed {} module at slot {s}", sel.kind.name()),
            None => format!("no connected placed {} module", sel.kind.name()),
        });
    }
    // one module per connector: two placed candidates on the same slot is a conflict
    let mut seen: Vec<&str> = Vec::new();
    for c in &cands {
        let s = c.slot.as_deref().unwrap_or("");
        if seen.contains(&s) {
            return Err(format!(
                "duplicate slot {s} for {} modules",
                sel.kind.name()
            ));
        }
        seen.push(s);
    }
    let mut targets: Vec<Target> = Vec::new();
    for c in &cands {
        let p = c.placement.as_ref().unwrap();
        for i in 0..sel.kind.control_count() {
            let (lx, ly) = local_cell(sel.kind, i, p.rot);
            targets.push(Target {
                serial: c.serial.clone(),
                kind: sel.kind,
                index: i,
                path: sel.kind.path(i),
                cell: (p.col + lx, p.row + ly),
                origin: (p.col, p.row),
            });
        }
    }
    // order
    let ref_center: Option<(f64, f64)> = match &sel.order {
        Some(Order::ByDistanceToKind(k)) => {
            if *k == SelKind::Base {
                return Err("by_distance_to:base is not a grid reference".into());
            }
            let dev = map
                .devices
                .values()
                .find(|d| {
                    d.kind == k.name() && d.connection == "connected" && d.placement.is_some()
                })
                .ok_or_else(|| format!("no placed {} module to measure distance from", k.name()))?;
            Some(module_center(*k, dev.placement.as_ref().unwrap()))
        }
        Some(Order::ByDistanceToSlot(s)) => {
            let dev = map
                .devices
                .values()
                .find(|d| d.slot.as_deref() == Some(s.as_str()) && d.placement.is_some())
                .ok_or_else(|| format!("no placed module at slot {s} to measure distance from"))?;
            let p = dev.placement.as_ref().unwrap();
            Some((p.col as f64, p.row as f64))
        }
        Some(Order::ByDistanceToCell(c, r)) => Some((*c as f64, *r as f64)),
        _ => None,
    };
    match &sel.order {
        None => targets.sort_by_key(|t| (t.origin, t.index)),
        Some(Order::ByGridX) => targets.sort_by_key(|t| (t.cell.0, t.cell.1, t.index)),
        Some(Order::ByGridY) => targets.sort_by_key(|t| (t.cell.1, t.cell.0, t.index)),
        Some(Order::ByDistanceToKind(_))
        | Some(Order::ByDistanceToSlot(_))
        | Some(Order::ByDistanceToCell(_, _)) => {
            let rc = ref_center.unwrap();
            targets.sort_by(|a, b| {
                dist(a.cell, rc)
                    .partial_cmp(&dist(b.cell, rc))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| (a.origin, a.index).cmp(&(b.origin, b.index)))
            });
        }
    }
    Ok(targets)
}

/// Map extracted colours onto the resolved paths (palette-aware).
/// `colors` is what the source region produced (1 for average/dominant, `columns` for
/// band). Returns (path, colour) per target.
pub fn assign_colors(
    paths: &[String],
    colors: &[Rgb],
    palette: &Option<Palette>,
) -> Result<Vec<(String, Rgb)>, String> {
    let n = paths.len();
    if n == 0 {
        return Ok(Vec::new());
    }
    match palette {
        Some(Palette::Colors { colors: list }) => {
            if list.is_empty() {
                return Err("palette colors list is empty".into());
            }
            let mut out = Vec::with_capacity(n);
            for (i, p) in paths.iter().enumerate() {
                let c = parse_hex(&list[i % list.len()])
                    .ok_or_else(|| format!("bad palette colour {:?}", list[i % list.len()]))?;
                out.push((p.clone(), c));
            }
            Ok(out)
        }
        Some(Palette::Gradient) => {
            let scale = |c: u8, f: f64| (c as f64 * f).round().clamp(0.0, 255.0) as u8;
            let factor = |i: usize| {
                if n > 1 {
                    0.35 + 0.65 * i as f64 / (n - 1) as f64
                } else {
                    1.0
                }
            };
            if n > 1 && colors.len() == n {
                // DS-181: with per-target band colours, each target keeps its own
                // hue and the gradient is the brightness ramp across the order
                Ok(paths
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let c = colors[i];
                        let f = factor(i);
                        (p.clone(), Rgb(scale(c.0, f), scale(c.1, f), scale(c.2, f)))
                    })
                    .collect())
            } else {
                let base = *colors
                    .first()
                    .ok_or_else(|| "gradient needs one source colour".to_string())?;
                Ok(paths
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let f = factor(i);
                        (
                            p.clone(),
                            Rgb(scale(base.0, f), scale(base.1, f), scale(base.2, f)),
                        )
                    })
                    .collect())
            }
        }
        None => {
            if colors.len() == 1 {
                Ok(paths.iter().map(|p| (p.clone(), colors[0])).collect())
            } else if colors.len() == n {
                Ok(paths
                    .iter()
                    .zip(colors.iter())
                    .map(|(p, c)| (p.clone(), *c))
                    .collect())
            } else {
                Err(format!(
                    "band produced {} colour(s) for {} target(s) (set columns={} or a palette)",
                    colors.len(),
                    n,
                    n
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::placement::{Placement, PlacementMap};
    use serde_json::json;
    use std::collections::HashMap;

    fn dev(serial: &str, kind: &str, slot: &str, placement: Option<Placement>) -> DeviceEntry {
        DeviceEntry {
            serial: serial.to_string(),
            kind: kind.to_string(),
            slot: Some(slot.to_string()),
            position: None,
            orientation: Some("horizontal".into()),
            connection: "connected".into(),
            placement,
        }
    }

    fn pl(col: i64, row: i64, rot: u32) -> Placement {
        Placement {
            col,
            row,
            rot,
            cols: 6,
            rows: 4,
            base: "horizontal".into(),
        }
    }

    fn map_with(devs: Vec<DeviceEntry>) -> PlacementMap {
        PlacementMap {
            devices: devs
                .into_iter()
                .map(|d| (d.serial.clone(), d))
                .collect::<HashMap<_, _>>(),
        }
    }

    /// Reference-like map: base 1-4-4, keys@2-3 (0,1,0), knobs@1-2-3 (0,0,0),
    /// dial@1-3-4 (4,2,180).
    fn ref_map() -> PlacementMap {
        map_with(vec![
            dev("BASE", "m0-base", "1-4-4", None),
            dev("KEYS", "keys", "2-3", Some(pl(0, 1, 0))),
            dev("KNOBS", "knobs", "1-2-3", Some(pl(0, 0, 0))),
            dev("DIAL", "dial", "1-3-4", Some(pl(4, 2, 180))),
        ])
    }

    #[test]
    fn kind_selector_resolves_all_controls_of_the_module() {
        let m = ref_map();
        let sel = Selector {
            kind: SelKind::Knobs,
            slot: None,
            order: None,
            palette: None,
            source_region: None,
        };
        let ts = resolve(&sel, &m).unwrap();
        assert_eq!(ts.len(), 3);
        assert_eq!(
            ts.iter().map(|t| t.path.as_str()).collect::<Vec<_>>(),
            vec![
                "/controls/knobs/0/led",
                "/controls/knobs/1/led",
                "/controls/knobs/2/led"
            ]
        );
        assert!(ts.iter().all(|t| t.serial == "KNOBS"));
    }

    #[test]
    fn slot_pin_selects_the_exact_connector() {
        let m = ref_map();
        let sel = Selector {
            kind: SelKind::Keys,
            slot: Some("2-3".into()),
            order: None,
            palette: None,
            source_region: None,
        };
        let ts = resolve(&sel, &m).unwrap();
        assert_eq!(ts.len(), 15);
        assert!(ts
            .iter()
            .all(|t| t.path.starts_with("/controls/keys/") && t.path.ends_with("/brightness")));
        // wrong slot -> unresolved
        let sel2 = Selector {
            slot: Some("9-9".into()),
            ..sel.clone()
        };
        assert!(resolve(&sel2, &m).is_err());
    }

    #[test]
    fn base_selector_is_placement_independent() {
        let m = ref_map();
        let sel = Selector {
            kind: SelKind::Base,
            slot: None,
            order: None,
            palette: None,
            source_region: None,
        };
        let ts = resolve(&sel, &m).unwrap();
        assert_eq!(ts.len(), 1);
        assert_eq!(ts[0].path, "/controls/base/led");
        assert_eq!(ts[0].serial, "BASE");
        let pinned = Selector {
            slot: Some("1-4-4".into()),
            ..sel.clone()
        };
        assert!(resolve(&pinned, &m).is_ok());
        let wrong = Selector {
            slot: Some("2-3".into()),
            ..sel.clone()
        };
        assert!(resolve(&wrong, &m).is_err());
    }

    #[test]
    fn by_grid_x_orders_keys_column_major() {
        let m = ref_map();
        let sel = Selector {
            kind: SelKind::Keys,
            slot: None,
            order: Some(Order::ByGridX),
            palette: None,
            source_region: None,
        };
        let ts = resolve(&sel, &m).unwrap();
        // keys@2-3 at (0,1) rot 0: key i local (i%5, i/5); by grid x -> columns first
        let idx: Vec<usize> = ts.iter().map(|t| t.index).collect();
        assert_eq!(idx, vec![0, 5, 10, 1, 6, 11, 2, 7, 12, 3, 8, 13, 4, 9, 14]);
    }

    #[test]
    fn by_distance_to_kind_orders_nearest_first() {
        let m = ref_map();
        // dial at (4,2) rot 180, centre (5,3). knobs at (0,0) rot 0: cells (0,0),(1,0),(2,0)
        // distances to (5,3): (2,0)->~4.24, (1,0)->~5.0, (0,0)->~5.83 -> order 2,1,0
        let sel = Selector {
            kind: SelKind::Knobs,
            slot: None,
            order: Some(Order::ByDistanceToKind(SelKind::Dial)),
            palette: None,
            source_region: None,
        };
        let ts = resolve(&sel, &m).unwrap();
        let idx: Vec<usize> = ts.iter().map(|t| t.index).collect();
        assert_eq!(idx, vec![2, 1, 0]);
    }

    #[test]
    fn by_distance_to_cell_and_slot_parse() {
        assert_eq!(
            Order::from_str("by_distance_to_cell:[3,2]").unwrap(),
            Order::ByDistanceToCell(3, 2)
        );
        assert_eq!(
            Order::from_str("by_distance_to:1-2-3").unwrap(),
            Order::ByDistanceToSlot("1-2-3".into())
        );
        assert_eq!(
            Order::from_str("by_distance_to:keys").unwrap(),
            Order::ByDistanceToKind(SelKind::Keys)
        );
        assert!(Order::from_str("by_distance_to:nope").is_err());
        // DS-181: by_grid_x_bands is an alias of by_grid_x
        assert_eq!(Order::from_str("by_grid_x_bands").unwrap(), Order::ByGridX);
        assert_eq!(Order::from_str("by_grid_x").unwrap(), Order::ByGridX);
        assert!(Order::from_str("by_distance_to_cell:[1]").is_err());
        assert!(Order::from_str("sideways").is_err());
        let m = ref_map();
        let sel = Selector {
            kind: SelKind::Knobs,
            slot: None,
            order: Some(Order::ByDistanceToCell(2, 0)),
            palette: None,
            source_region: None,
        };
        let ts = resolve(&sel, &m).unwrap();
        assert_eq!(ts[0].index, 2, "nearest knob to (2,0) is index 2");
        // slot reference: keys connector cell (0,1)
        let sel2 = Selector {
            order: Some(Order::ByDistanceToSlot("2-3".into())),
            ..sel.clone()
        };
        let ts2 = resolve(&sel2, &m).unwrap();
        assert_eq!(
            ts2[0].index, 0,
            "nearest knob to keys cell (0,1) is index 0 at (0,0)"
        );
    }

    #[test]
    fn duplicate_slot_is_rejected() {
        let m = map_with(vec![
            dev("K1", "knobs", "1-2-3", Some(pl(0, 0, 0))),
            dev("K2", "knobs", "1-2-3", Some(pl(2, 2, 0))),
        ]);
        let sel = Selector {
            kind: SelKind::Knobs,
            slot: None,
            order: None,
            palette: None,
            source_region: None,
        };
        let err = resolve(&sel, &m).unwrap_err();
        assert!(err.contains("duplicate slot"), "{err}");
    }

    #[test]
    fn disconnected_and_unplaced_modules_drop_out() {
        let mut m = ref_map();
        m.devices.get_mut("KNOBS").unwrap().connection = "disconnected".into();
        let sel = Selector {
            kind: SelKind::Knobs,
            slot: None,
            order: None,
            palette: None,
            source_region: None,
        };
        assert!(
            resolve(&sel, &m).is_err(),
            "stale/disconnected serial must drop"
        );
        // unplaced (placement null) also drops
        let mut m2 = ref_map();
        m2.devices.get_mut("KNOBS").unwrap().placement = None;
        assert!(resolve(&sel, &m2).is_err());
    }

    #[test]
    fn rotation_transposes_local_cells() {
        // knobs at rot 90: local (x,y)->(rows-1-y, x); rows=1 -> (0-y? ) with 3 knobs
        // cols=3, rows=1: rot90 maps (x,0) -> (0, x) — cells (0,0),(0,1),(0,2)
        assert_eq!(local_cell(SelKind::Knobs, 0, 90), (0, 0));
        assert_eq!(local_cell(SelKind::Knobs, 2, 90), (0, 2));
        assert_eq!(local_cell(SelKind::Keys, 6, 0), (1, 1));
        assert_eq!(local_cell(SelKind::Keys, 6, 90), (1, 1)); // rows=3: (3-1-1, 1) = (1,1)
        assert_eq!(local_cell(SelKind::Keys, 0, 180), (4, 2));
    }

    #[test]
    fn palette_gradient_ramps_and_colors_cycle() {
        let paths = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let g = assign_colors(&paths, &[Rgb(200, 100, 50)], &Some(Palette::Gradient)).unwrap();
        assert_eq!(g[0].1, Rgb(70, 35, 18)); // 0.35 ramp
        assert_eq!(g[2].1, Rgb(200, 100, 50)); // 1.0
        let cols = assign_colors(
            &paths,
            &[Rgb(1, 2, 3)],
            &Some(Palette::Colors {
                colors: vec!["#ff0000".into(), "#00ff00".into()],
            }),
        )
        .unwrap();
        assert_eq!(cols[0].1, Rgb(255, 0, 0));
        assert_eq!(cols[1].1, Rgb(0, 255, 0));
        assert_eq!(cols[2].1, Rgb(255, 0, 0), "cycles");
        // DS-181: gradient over per-target band colours ramps each colour's
        // brightness across the order (hue stays per position)
        let gb = assign_colors(
            &paths,
            &[Rgb(200, 0, 0), Rgb(0, 200, 0), Rgb(0, 0, 200)],
            &Some(Palette::Gradient),
        )
        .unwrap();
        assert_eq!(gb[0].1, Rgb(70, 0, 0)); // red at 0.35
        assert_eq!(gb[1].1, Rgb(0, 135, 0)); // green at ~0.675
        assert_eq!(gb[2].1, Rgb(0, 0, 200)); // blue at 1.0
    }

    #[test]
    fn band_zip_requires_matching_counts() {
        let paths = vec!["a".to_string(), "b".to_string()];
        assert!(assign_colors(&paths, &[Rgb(1, 1, 1), Rgb(2, 2, 2)], &None).is_ok());
        assert!(
            assign_colors(&paths, &[Rgb(1, 1, 1)], &None).is_ok(),
            "single colour paints all"
        );
        let three = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let err = assign_colors(&three, &[Rgb(1, 1, 1), Rgb(2, 2, 2)], &None).unwrap_err();
        assert!(err.contains("2 colour(s) for 3 target(s)"), "{err}");
    }

    #[test]
    fn selector_json_roundtrip() {
        let s = r##"{"kind":"knobs","slot":"1-2-3","order":"by_distance_to:keys","palette":{"colors":["#ff8800","#00ff88"]},"source_region":{"frame":"keys","mode":"band","columns":3}}"##;
        let sel: Selector = serde_json::from_str(s).unwrap();
        assert_eq!(sel.kind, SelKind::Knobs);
        assert_eq!(sel.slot.as_deref(), Some("1-2-3"));
        assert_eq!(sel.order, Some(Order::ByDistanceToKind(SelKind::Keys)));
        assert_eq!(
            sel.palette,
            Some(Palette::Colors {
                colors: vec!["#ff8800".into(), "#00ff88".into()]
            })
        );
        let sr = sel.source_region.as_ref().unwrap();
        assert_eq!(sr.frame, "keys");
        assert_eq!(sr.columns, 3);
        let back = serde_json::to_string(&sel).unwrap();
        let sel2: Selector = serde_json::from_str(&back).unwrap();
        assert_eq!(sel, sel2);
        assert!(serde_json::from_str::<Selector>(r#"{"kind":"nope"}"#).is_err());
        assert!(serde_json::from_str::<Selector>(r#"{"kind":"knobs","order":"bogus"}"#).is_err());
        let _ = json!(null);
    }
}
