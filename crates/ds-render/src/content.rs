//! The content schema: what the renderer reads from `/controls` state
//! (`schemas/state.json` `screenControl` / `visual` / `panelVisual`).
//!
//! Consumers send **content** here — colour tiles, file images, tabler icon ids, text,
//! labels — never pixels. The renderer turns it into frames.

use serde::Serialize;
use serde_json::Value;

/// One visual (`/controls/.../image`), parsed from the state value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Visual {
    /// Solid colour `{"kind":"color","value":"#rrggbb"}`.
    Color(String),
    /// `{"kind":"file","path":"/abs"}` — decoded and fitted by the canvas.
    File(String),
    /// `{"kind":"icon","name":"tabler:<name>"}` (`schemas/state.json` `visual`) — drawn
    /// as a glyph box standing in for the tabler icon.
    Icon(String),
    /// `{"kind":"text","value":"…","fg"?,"bg"?}`.
    Text {
        value: String,
        fg: Option<String>,
        bg: Option<String>,
    },
    /// `{"kind":"frame",…}` — a frame reference; the renderer does not chase these
    /// (it IS the frame producer), so they render as their fallback dark tile.
    Frame,
    /// Panel-only bulk `{"kind":"colors","value":[15 × "#rrggbb"]}` (DS-111).
    Colors(Vec<String>),
}

impl Visual {
    /// Parse a state `image` value; `None` when absent/other.
    pub fn from_value(v: &Value) -> Option<Visual> {
        let kind = v.get("kind")?.as_str()?;
        Some(match kind {
            "color" => Visual::Color(v.get("value")?.as_str()?.to_string()),
            "file" => Visual::File(v.get("path")?.as_str()?.to_string()),
            "icon" => Visual::Icon(v.get("name")?.as_str()?.to_string()),
            "text" => Visual::Text {
                value: v.get("value")?.as_str()?.to_string(),
                fg: v.get("fg").and_then(Value::as_str).map(str::to_string),
                bg: v.get("bg").and_then(Value::as_str).map(str::to_string),
            },
            "frame" => Visual::Frame,
            "colors" => Visual::Colors(
                v.get("value")?
                    .as_array()?
                    .iter()
                    .map(|c| c.as_str().unwrap_or("#000000").to_string())
                    .collect(),
            ),
            _ => return None,
        })
    }
}

/// One screen control's content: image + label (+ brightness, unused by the renderer).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ControlContent {
    pub image: Option<Visual>,
    pub label: Option<String>,
}

/// The whole content state the renderer composes from (`/controls`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ContentState {
    /// `/controls/panel/image` (may be the bulk `colors` visual).
    pub panel: Option<Visual>,
    /// `/controls/keys/<0-14>` — index → content.
    pub keys: [ControlContent; 15],
    /// `/controls/dial`.
    pub dial: ControlContent,
}

impl ContentState {
    /// Parse `/controls` from a state `get` reply value.
    pub fn from_controls(v: &Value) -> Self {
        let mut out = ContentState::default();
        if let Some(p) = v.get("panel").and_then(|p| p.get("image")) {
            out.panel = Visual::from_value(p);
        }
        if let Some(keys) = v.get("keys").and_then(Value::as_object) {
            for (k, ctl) in keys {
                let Ok(i) = k.parse::<usize>() else { continue };
                if i >= 15 {
                    continue;
                }
                let mut cc = ControlContent::default();
                if let Some(img) = ctl.get("image") {
                    cc.image = Visual::from_value(img);
                }
                if let Some(l) = ctl.get("label").and_then(Value::as_str) {
                    cc.label = Some(l.to_string());
                }
                out.keys[i] = cc;
            }
        }
        if let Some(dial) = v.get("dial") {
            if let Some(img) = dial.get("image") {
                out.dial.image = Visual::from_value(img);
            }
            if let Some(l) = dial.get("label").and_then(Value::as_str) {
                out.dial.label = Some(l.to_string());
            }
        }
        out
    }

    /// A cheap content revision for change detection (rendered into the frame anyway).
    pub fn signature(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// Parse `"#rrggbb"` into RGB bytes (None on bad input).
pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(h, 16).ok()?;
    Some([
        ((n >> 16) & 0xff) as u8,
        ((n >> 8) & 0xff) as u8,
        (n & 0xff) as u8,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_visuals_and_content_state() {
        let controls = json!({
            "panel": {"image": {"kind": "color", "value": "#101018"}},
            "keys": {
                "0": {"image": {"kind": "color", "value": "#ff8800"}, "label": "Salon"},
                "3": {"image": {"kind": "icon", "name": "tabler:bolt"}},
                "7": {"image": {"kind": "text", "value": "Hi", "fg": "#ffffff", "bg": "#000000"}},
                "15": {"image": {"kind": "color", "value": "#ff0000"}}  // out of range: ignored
            },
            "dial": {"image": {"kind": "file", "path": "/tmp/x.png"}, "label": "Menu"}
        });
        let cs = ContentState::from_controls(&controls);
        assert_eq!(cs.panel, Some(Visual::Color("#101018".into())));
        assert_eq!(cs.keys[0].image, Some(Visual::Color("#ff8800".into())));
        assert_eq!(cs.keys[0].label.as_deref(), Some("Salon"));
        assert_eq!(cs.keys[3].image, Some(Visual::Icon("tabler:bolt".into())));
        assert_eq!(
            cs.keys[7].image,
            Some(Visual::Text {
                value: "Hi".into(),
                fg: Some("#ffffff".into()),
                bg: Some("#000000".into())
            })
        );
        assert!(
            !cs.signature().contains("ff0000"),
            "index 15 is not a key (S8) and must be ignored"
        );
        assert_eq!(cs.dial.image, Some(Visual::File("/tmp/x.png".into())));
        assert_eq!(cs.dial.label.as_deref(), Some("Menu"));
        assert!(!cs.signature().is_empty());
    }

    #[test]
    fn colors_bulk_visual_parses_15_entries() {
        let v = json!({"kind": "colors", "value": (0..15).map(|i| format!("#{:06x}", i * 1000)).collect::<Vec<_>>()});
        match Visual::from_value(&v).unwrap() {
            Visual::Colors(c) => assert_eq!(c.len(), 15),
            other => panic!("{other:?}"),
        }
        assert_eq!(parse_hex("#3366ff"), Some([0x33, 0x66, 0xff]));
        assert_eq!(parse_hex("#fff"), None);
        assert_eq!(parse_hex("3366ff"), None);
    }
}
