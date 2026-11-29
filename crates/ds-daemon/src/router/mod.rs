//! The event bus and router of ds-daemon (ticket DS-040; contract
//! `docs/contracts/actions.md`, component `docs/components/event-router.md`).
//!
//! Every event source lands on the [`Bus`]:
//!
//! - **state changes** — the state task publishes one [`Event::State`] per changed path
//!   per committed revision (frames and `/telemetry/*` never enter the bus, S1);
//! - **device input** — the device task decodes input reports with [`InputDecoder`] into
//!   `deck/control/<control>/<gesture>` events, and connect/disconnect into
//!   `deck/device/<serial>/<event>`;
//! - **daemon lifecycle** — `daemon/start`, `daemon/stop`;
//! - **external emits** — the IPC `emit` op publishes `app/<sender>/<topic>` (or any
//!   schema-allowed `deck/…` topic) with the given payload.
//!
//! Subscribers (IPC `subscribe`/`unsubscribe` ops, later the binding engine of DS-041/042)
//! register a [`Pattern`]: a **state-path pattern** (the wire `path` names a state path,
//! e.g. `/controls/keys/*` — matching keeps the exact `ds-state` prefix semantics) or a
//! **topic pattern** (the wire `path` starts with a topic root: `/deck/…`, `/app/…`,
//! `/daemon/…`, `/plugin/…`; the leading `/` is stripped and [`topics::TopicPattern`]
//! matching applies, where `.` and `/` both separate segments). `/telemetry/*`
//! subscriptions stay on the direct store subscription and never touch the bus (S1).
//!
//! Dispatch order, wildcard rules and backpressure are documented on [`bus`] and in the
//! two docs; in one line: exact patterns before wildcard patterns, subscription order
//! within each group, FIFO per subscriber, bounded queue with drop-oldest + counted
//! `dropped` messages so publishers never block.
//!
//! ## Binding dispatch (DS-042) and transactional ingest (DS-044)
//!
//! [`Engine`] (this module's wrapper around the DS-042 [`steps::Engine`]) subscribes ONE
//! forwarder on the real bus, catch-all topic pattern `*`, so every producer above
//! reaches the router through the one bus, in arrival order (one drainer, FIFO):
//!
//! - **mirrored topics** ([`ingest::mirror_path`], today `app/focus/changed` → `/focus`)
//!   go through [`ingest::Ingest`] — the S7 atomic ingest that mirrors the payload into
//!   state and dispatches the matching bindings in ONE transaction;
//! - **everything else** is dispatched by the DS-042 [`steps::Engine`] on its private
//!   bus (exact topic first, then `*` wildcards, array order; `when` evaluation via
//!   [`when::eval_when`]; the closed step vocabulary via [`steps`]). Events the engine
//!   itself publishes there (`emit` steps, `binding-error`) are relayed back onto the
//!   real bus so external subscribers see them, marked so the forwarder skips the copy.
//!
//! Step failures publish `deck/system/binding-error` and the remaining steps still run;
//! `emit` re-enters the router with a recursion cap of [`steps::MAX_EMIT_DEPTH`].

pub mod bus;
pub mod ingest;
pub mod steps;
pub mod topics;
pub mod when;

pub use bus::{Bus, Event, FnSink, IpcSink, Sink, StormConfig, SUBSCRIBER_QUEUE_CAP};
pub use steps::{step_metrics, BINDING_ERROR_TOPIC, MAX_EMIT_DEPTH, STEP_BUDGET};
pub use topics::TopicPattern;
pub use when::eval_when;

/// DS-163: spawn the `/telemetry/router` sampler — every second, write the storm-guard
/// counters (`events_emitted`, `events_shed`, `storm_windows`, `samples`, `sampled_at`)
/// through `Store::set_telemetry` (non-durable, no rev, S1).
pub fn spawn_router_telemetry(
    bus: Bus,
    store: std::sync::Arc<ds_state::Store>,
    shutdown: crate::lifecycle::Shutdown,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("ds-router-telemetry".into())
        .spawn(move || {
            let mut samples = 0u64;
            loop {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
                while std::time::Instant::now() < deadline {
                    if shutdown.get() {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                let (emitted, shed, windows, active) = bus.storm_stats();
                samples += 1;
                let value = json!({
                    "events_emitted": emitted,
                    "events_shed": shed,
                    "storm_windows": windows,
                    "samples": samples,
                    "storm_active": active,
                    "sampled_at": crate::lifecycle::rfc3339_utc(crate::lifecycle::now_secs()),
                });
                if let Err(e) = store.set_telemetry("/telemetry/router", value) {
                    crate::lifecycle::log(
                        "warn",
                        "ds-daemon::router",
                        &format!("telemetry sample for /telemetry/router failed: {e}"),
                    );
                }
            }
        })
        .expect("spawn router telemetry thread")
}

use crate::state::StateHandle;
use ds_ipc::error::{ErrorCode, IpcError};
use ds_state::Path;
use serde_json::{json, Value};
use std::sync::Arc;

use ds_protocol::{Input, ModuleKind, Orientation};
use mh_device::ModuleId;

/// The router engine wired into the daemon: the DS-040 bus + DS-042 step engine +
/// DS-044 transactional ingest.
///
/// [`Engine::new`] subscribes one forwarder on the real `bus` (catch-all topic pattern
/// `*`, a single drainer thread, so events are routed in arrival order) and gives the
/// DS-042 [`steps::Engine`] a private bus:
///
/// - events on a mirrored topic ([`ingest::mirror_path`], today `app/focus/changed`)
///   are ingested transactionally ([`ingest::Ingest`]): the payload is mirrored into
///   state and the matching bindings are dispatched in ONE transaction (S7);
/// - every other topic event is handed to [`steps::Engine::dispatch`];
/// - events the steps engine publishes on its private bus (`emit`-step events,
///   `binding-error`) are relayed onto the real bus so external subscribers see them,
///   marked so the forwarder does not dispatch them twice.
pub struct Engine {
    steps: Arc<steps::Engine>,
    ingest: Arc<ingest::Ingest>,
}

impl Engine {
    /// Create the engine: wire the ingest forwarder + relay around `bus` and the steps
    /// engine. `state` is the handle to the state task (single writer).
    pub fn new(bus: Bus, state: StateHandle) -> Arc<Self> {
        let engine_bus = Bus::new();
        let steps = steps::Engine::new(engine_bus.clone(), state.clone());
        let ingest = ingest::Ingest::new(bus.clone(), state.clone(), steps.clone(), engine_bus);
        Arc::new(Self { steps, ingest })
    }

    /// Route one event (as if published on the real bus): mirrored topics through the
    /// transactional ingest, everything else to the binding engine. `depth` is the
    /// emit-recursion depth (0 for published events).
    pub fn dispatch(self: &Arc<Self>, topic: &str, payload: &Value, depth: u32) {
        self.ingest.route(topic, payload, depth);
    }

    /// Ingest one mirrored-topic event directly; returns the committing rev or the
    /// rejection error (no state change on error).
    pub fn try_ingest(
        self: &Arc<Self>,
        topic: &str,
        payload: &Value,
        depth: u32,
    ) -> Result<u64, IpcError> {
        self.ingest.try_ingest(topic, payload, depth)
    }

    /// The DS-042 binding step engine.
    pub fn steps(&self) -> &Arc<steps::Engine> {
        &self.steps
    }
}

/// A subscription pattern: state-path or topic.
#[derive(Debug, Clone)]
pub enum Pattern {
    /// A state-path pattern (`/controls/keys/*`) — exact `ds-state` matching semantics.
    State(Path),
    /// A topic pattern (`deck/control/keys/*`) — `topics::TopicPattern` semantics.
    Topic(TopicPattern),
}

impl Pattern {
    /// Parse the wire `path` of a `subscribe` op. Topic roots (`deck`, `app`, `daemon`,
    /// `plugin`) as the first segment make it a topic pattern (leading `/` stripped);
    /// anything else is validated as a state path exactly like before (E_PATH on unknown
    /// top-level sections).
    pub fn parse_wire(wire: &str) -> Result<Self, IpcError> {
        let first = wire.trim_start_matches('/').split('/').next().unwrap_or("");
        if topics::is_topic_root(first) {
            let raw = wire.trim_start_matches('/');
            let pat = TopicPattern::parse(raw).map_err(|e| {
                IpcError::new(ErrorCode::EPath, format!("bad topic pattern {wire:?}: {e}"))
            })?;
            return Ok(Pattern::Topic(pat));
        }
        let path = Path::parse(wire).map_err(crate::state::state_error)?;
        path.validate_read().map_err(crate::state::state_error)?;
        Ok(Pattern::State(path))
    }

    /// The original wire spelling (as sent in the `subscribe` op).
    pub fn as_wire(&self) -> String {
        match self {
            Pattern::State(p) => p.as_str().to_string(),
            Pattern::Topic(p) => format!("/{}", p.as_str()),
        }
    }

    /// Whether the pattern contains a `*` wildcard (dispatch-order grouping).
    pub fn is_wildcard(&self) -> bool {
        match self {
            Pattern::State(p) => p.has_wildcard(),
            Pattern::Topic(p) => p.is_wildcard(),
        }
    }

    /// Whether this pattern matches the event.
    pub fn matches(&self, ev: &Event) -> bool {
        match (self, ev) {
            (Pattern::State(p), Event::State { path, .. }) => match Path::parse(path) {
                Ok(ep) => p.matches(&ep),
                Err(_) => false,
            },
            (Pattern::Topic(p), Event::Topic { topic, .. }) => p.matches(topic),
            _ => false,
        }
    }
}

/// A `deck/device/<serial>/<event>` lifecycle event. The serial is passed through
/// [`topics::topic_safe_serial`] first: a module whose USB serial is unreadable is
/// identified by its OS path (`3-2.2.2:1.0`), which is not a legal topic segment —
/// publishing it raw used to panic the device thread (DS-134).
pub fn device_event(serial: &str, event: &str, payload: Value) -> Event {
    let serial = topics::topic_safe_serial(serial);
    let topic = format!("deck/device/{serial}/{event}");
    debug_assert!(
        topics::validate_topic(&topic).is_ok(),
        "bad device topic {topic}"
    );
    Event::topic(topic, payload)
}

/// Map a committed state path to its `deck/control/<control>/<aspect>` topic event
/// (DS-144). LED-plane and backlight paths publish their change as a topic **in addition
/// to** the ordinary state event, so topic subscribers (bindings, `/preview/ws`
/// `/deck/…` subscriptions) see LED/backlight changes:
///
/// | state path | topic | payload |
/// |---|---|---|
/// | `/controls/base/led` | `deck/control/base/led` | `{"control":"base","led":{…}}` |
/// | `/controls/{knobs,faders,rollers}/<n>/led` | `deck/control/<kind>.<n>/led` | `{"control","index","led":{…}}` |
/// | `/controls/keys/<n>/brightness` | `deck/control/keys.<n>/backlight` | `{"control","key","brightness":N}` |
/// | `/controls/dial/brightness` | `deck/control/dial/backlight` | `{"control":"dial","brightness":N}` |
///
/// The event carries no `rev` (only state events do, actions.md §1); the state event for
/// the same commit carries it. Returns `None` for every other path (and for out-of-range
/// indices, which the state schema rejects anyway).
pub fn control_aspect_event(path: &str, value: &Value) -> Option<Event> {
    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let (topic, payload) = match segs.as_slice() {
        ["controls", "base", "led"] => (
            "deck/control/base/led".to_string(),
            json!({"control": "base", "led": value}),
        ),
        ["controls", kind @ ("knobs" | "faders" | "rollers"), n, "led"] => {
            let control = format!("{kind}.{n}");
            topics::validate_control(&control).ok()?;
            let index: u64 = n.parse().ok()?;
            (
                format!("deck/control/{control}/led"),
                json!({"control": control, "index": index, "led": value}),
            )
        }
        ["controls", "keys", n, "brightness"] => {
            let control = format!("keys.{n}");
            topics::validate_control(&control).ok()?;
            let key: u64 = n.parse().ok()?;
            (
                format!("deck/control/{control}/backlight"),
                json!({"control": control, "key": key, "brightness": value}),
            )
        }
        ["controls", "dial", "brightness"] => (
            "deck/control/dial/backlight".to_string(),
            json!({"control": "dial", "brightness": value}),
        ),
        _ => return None,
    };
    debug_assert!(
        topics::validate_topic(&topic).is_ok(),
        "bad aspect topic {topic}"
    );
    Some(Event::topic(topic, payload))
}

/// Decode device input reports into bus events. Tracks the previous key/fader state so
/// the full-state `Input::Keys`/`Input::Faders` reports become per-control
/// down/up/slide gestures (mh-protocol sends full state on every change).
///
/// Mapping (actions.md §1):
///
/// | input report | topic | payload |
/// |---|---|---|
/// | `Keys` (diff) | `deck/control/keys.<i>/down\|up` | `{"control","key","pressed"}` |
/// | `Dial { delta }` | `deck/control/dial/rotate` | `{"control":"dial","delta"}` |
/// | `DialPress` | `deck/control/dial/down\|up` | `{"control":"dial","pressed"}` |
/// | `Knob { index, delta }` | `deck/control/knobs.<i>/rotate` | `{"control","index","delta"}` |
/// | `KnobPress` | `deck/control/knobs.<i>/down\|up` | `{"control","index","pressed"}` |
/// | `Roller { index, delta }` | `deck/control/rollers.<i>/rotate` | `{"control","index","delta"}` |
/// | `Faders` (diff) | `deck/control/faders.<i>/slide` | `{"control","index","value"}` |
/// | `Orientation` | `deck/device/<serial>/orientation` | `{"orientation"}` |
///
/// `long`/`double` gestures need hold/double timing and are not synthesized yet (they
/// land with the binding engine, DS-042); `Unknown` reports produce no event.
pub struct InputDecoder {
    prev_keys: [bool; 15],
    prev_faders: [u8; 5],
    // DS-163: the tilt switch heartbeats an orientation report ~2/s on hardware; a
    // duplicate report (same orientation as the last one decoded) produces NO event, so
    // an idle deck emits zero orientation events. A fresh decoder (reconnect) emits the
    // first report again, so consumers always learn the orientation after a reconnect.
    prev_orientation: Option<Orientation>,
}

impl Default for InputDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl InputDecoder {
    /// A fresh decoder (previous state: nothing pressed, faders 0, no orientation seen).
    pub fn new() -> Self {
        Self {
            prev_keys: [false; 15],
            prev_faders: [0; 5],
            prev_orientation: None,
        }
    }

    /// Decode one input report from `module` into zero or more bus events.
    pub fn decode(&mut self, module: &ModuleId, input: &Input) -> Vec<Event> {
        match input {
            Input::Keys(keys) => {
                let mut out = Vec::new();
                for (i, pressed) in keys.iter().enumerate() {
                    if *pressed != self.prev_keys[i] {
                        let gesture = if *pressed { "down" } else { "up" };
                        out.push(Event::topic(
                            format!("deck/control/keys.{i}/{gesture}"),
                            json!({"control": format!("keys.{i}"), "key": i, "pressed": pressed}),
                        ));
                    }
                }
                self.prev_keys = *keys;
                out
            }
            Input::Faders(values) => {
                let mut out = Vec::new();
                for (i, v) in values.iter().enumerate() {
                    if *v != self.prev_faders[i] {
                        out.push(Event::topic(
                            format!("deck/control/faders.{i}/slide"),
                            json!({"control": format!("faders.{i}"), "index": i, "value": v}),
                        ));
                    }
                }
                self.prev_faders = *values;
                out
            }
            Input::Knob { index, delta } => vec![Event::topic(
                format!("deck/control/knobs.{index}/rotate"),
                json!({"control": format!("knobs.{index}"), "index": index, "delta": delta}),
            )],
            Input::KnobPress { index, pressed } => {
                let gesture = if *pressed { "down" } else { "up" };
                vec![Event::topic(
                    format!("deck/control/knobs.{index}/{gesture}"),
                    json!({"control": format!("knobs.{index}"), "index": index, "pressed": pressed}),
                )]
            }
            Input::Roller { index, delta } => vec![Event::topic(
                format!("deck/control/rollers.{index}/rotate"),
                json!({"control": format!("rollers.{index}"), "index": index, "delta": delta}),
            )],
            Input::Dial { delta } => vec![Event::topic(
                "deck/control/dial/rotate",
                json!({"control": "dial", "delta": delta}),
            )],
            Input::DialPress { pressed } => {
                let gesture = if *pressed { "down" } else { "up" };
                vec![Event::topic(
                    format!("deck/control/dial/{gesture}"),
                    json!({"control": "dial", "pressed": pressed}),
                )]
            }
            Input::Orientation(o) => {
                // DS-163: change-detected — a heartbeat report repeating the last
                // orientation is not an event.
                if self.prev_orientation == Some(*o) {
                    return Vec::new();
                }
                self.prev_orientation = Some(*o);
                vec![device_event(
                    &module.serial,
                    "orientation",
                    json!({"orientation": match o {
                        Orientation::Horizontal => "horizontal",
                        Orientation::Vertical => "vertical",
                    }}),
                )]
            }
            Input::Unknown { tag, payload } => {
                let _ = (tag, payload);
                Vec::new()
            }
        }
    }
}

/// The module kind an input report belongs to (for logs/sanity; the decoder is
/// kind-agnostic because the report itself says what it is).
pub fn module_kind_name(kind: ModuleKind) -> &'static str {
    match kind {
        ModuleKind::Base => "base",
        ModuleKind::Keys => "keys",
        ModuleKind::Dial => "dial",
        ModuleKind::Knobs => "knobs",
        ModuleKind::Faders => "faders",
        ModuleKind::Rollers => "rollers",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds_protocol::Input;

    fn keys_module() -> ModuleId {
        ModuleId {
            kind: ModuleKind::Keys,
            serial: "virtual-0102".into(),
        }
    }

    fn dial_module() -> ModuleId {
        ModuleId {
            kind: ModuleKind::Dial,
            serial: "virtual-0202".into(),
        }
    }

    #[test]
    fn pattern_parse_wire_splits_topic_and_state() {
        match Pattern::parse_wire("/deck/control/keys/*").unwrap() {
            Pattern::Topic(p) => {
                assert_eq!(p.as_str(), "deck/control/keys/*");
                assert!(p.matches("deck/control/keys.0/down"));
            }
            _ => panic!("must be a topic pattern"),
        }
        match Pattern::parse_wire("/controls/keys/*").unwrap() {
            Pattern::State(p) => assert_eq!(p.as_str(), "/controls/keys/*"),
            _ => panic!("must be a state pattern"),
        }
        assert_eq!(Pattern::parse_wire("/app/*").unwrap().as_wire(), "/app/*");
        // unknown top-level state path still fails like before (E_PATH)
        let err = Pattern::parse_wire("/nope").unwrap_err();
        assert_eq!(err.code, ErrorCode::EPath);
        // bad topic syntax
        assert!(Pattern::parse_wire("/deck/bad seg").is_err());
    }

    #[test]
    fn keys_report_becomes_down_then_up_per_changed_key() {
        let mut d = InputDecoder::new();
        let m = keys_module();
        let mut keys = [false; 15];
        keys[0] = true;
        keys[3] = true;
        let evs = d.decode(&m, &Input::Keys(keys));
        let topics: Vec<&str> = evs.iter().map(|e| e.subject()).collect();
        assert_eq!(
            topics,
            vec!["deck/control/keys.0/down", "deck/control/keys.3/down"]
        );
        assert_eq!(evs[0].wire()["payload"]["pressed"], true);
        assert_eq!(evs[0].wire()["topic"], "deck/control/keys.0/down");
        for e in &evs {
            topics::validate_topic(e.subject()).unwrap();
            ds_ipc::message::validate_server_message(&e.wire()).unwrap();
        }
        // same state again -> no events
        assert!(d.decode(&m, &Input::Keys(keys)).is_empty());
        // release key 0, keep 3
        keys[0] = false;
        let evs = d.decode(&m, &Input::Keys(keys));
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].subject(), "deck/control/keys.0/up");
        assert_eq!(evs[0].wire()["payload"]["pressed"], false);
    }

    #[test]
    fn dial_knob_roller_fader_inputs_map_to_control_topics() {
        let mut d = InputDecoder::new();
        let dial = dial_module();
        let evs = d.decode(&dial, &Input::Dial { delta: -1 });
        assert_eq!(evs[0].subject(), "deck/control/dial/rotate");
        assert_eq!(evs[0].wire()["payload"]["delta"], -1);
        let evs = d.decode(&dial, &Input::DialPress { pressed: true });
        assert_eq!(evs[0].subject(), "deck/control/dial/down");
        let evs = d.decode(&dial, &Input::DialPress { pressed: false });
        assert_eq!(evs[0].subject(), "deck/control/dial/up");

        let knobs = ModuleId {
            kind: ModuleKind::Knobs,
            serial: "virtual-0302".into(),
        };
        let evs = d.decode(&knobs, &Input::Knob { index: 2, delta: 1 });
        assert_eq!(evs[0].subject(), "deck/control/knobs.2/rotate");
        let evs = d.decode(
            &knobs,
            &Input::KnobPress {
                index: 0,
                pressed: true,
            },
        );
        assert_eq!(evs[0].subject(), "deck/control/knobs.0/down");

        let rollers = ModuleId {
            kind: ModuleKind::Rollers,
            serial: "virtual-0402".into(),
        };
        let evs = d.decode(&rollers, &Input::Roller { index: 1, delta: 1 });
        assert_eq!(evs[0].subject(), "deck/control/rollers.1/rotate");

        let faders = ModuleId {
            kind: ModuleKind::Faders,
            serial: "virtual-0502".into(),
        };
        let evs = d.decode(&faders, &Input::Faders([10, 0, 0, 0, 100]));
        let topics: Vec<&str> = evs.iter().map(|e| e.subject()).collect();
        assert_eq!(
            topics,
            vec!["deck/control/faders.0/slide", "deck/control/faders.4/slide"]
        );
        assert_eq!(evs[0].wire()["payload"]["value"], 10);
        // unchanged faders -> no events
        assert!(d
            .decode(&faders, &Input::Faders([10, 0, 0, 0, 100]))
            .is_empty());
        // unknown reports produce nothing
        assert!(d
            .decode(
                &dial,
                &Input::Unknown {
                    tag: 0x99,
                    payload: vec![1]
                }
            )
            .is_empty());
    }

    #[test]
    fn orientation_becomes_a_device_event() {
        let mut d = InputDecoder::new();
        let base = ModuleId {
            kind: ModuleKind::Base,
            serial: "virtual-0002".into(),
        };
        let evs = d.decode(&base, &Input::Orientation(Orientation::Horizontal));
        assert_eq!(evs[0].subject(), "deck/device/virtual-0002/orientation");
        assert_eq!(evs[0].wire()["payload"]["orientation"], "horizontal");
        topics::validate_topic(evs[0].subject()).unwrap();
    }

    #[test]
    fn ds163_duplicate_orientation_heartbeat_produces_no_event() {
        let mut d = InputDecoder::new();
        let base = ModuleId {
            kind: ModuleKind::Base,
            serial: "virtual-0002".into(),
        };
        // first report always emits (fresh decoder = post-reconnect state recovery)
        assert_eq!(
            d.decode(&base, &Input::Orientation(Orientation::Horizontal))
                .len(),
            1
        );
        // tilt-switch heartbeat ~2/s with an unchanged value: no events
        for _ in 0..10 {
            assert!(
                d.decode(&base, &Input::Orientation(Orientation::Horizontal))
                    .is_empty(),
                "duplicate orientation report must not produce an event"
            );
        }
        // an actual rotation emits exactly one event
        assert_eq!(
            d.decode(&base, &Input::Orientation(Orientation::Vertical))
                .len(),
            1
        );
        assert!(
            d.decode(&base, &Input::Orientation(Orientation::Vertical))
                .is_empty(),
            "vertical heartbeat must not produce an event either"
        );
    }

    #[test]
    fn control_aspect_event_maps_led_and_backlight_paths() {
        // base LED
        let ev = control_aspect_event(
            "/controls/base/led",
            &json!({"mode": "static", "color": "#00ffcc", "brightness": 90}),
        )
        .unwrap();
        assert_eq!(ev.subject(), "deck/control/base/led");
        assert_eq!(ev.wire()["payload"]["control"], "base");
        assert_eq!(ev.wire()["payload"]["led"]["color"], "#00ffcc");
        assert!(ev.wire().get("rev").is_none(), "topic events carry no rev");
        topics::validate_topic(ev.subject()).unwrap();
        ds_ipc::message::validate_server_message(&ev.wire()).unwrap();
        // indexed LED controls
        let ev = control_aspect_event(
            "/controls/knobs/2/led",
            &json!({"mode": "rainbow", "color": "#000000", "brightness": 50}),
        )
        .unwrap();
        assert_eq!(ev.subject(), "deck/control/knobs.2/led");
        assert_eq!(ev.wire()["payload"]["index"], 2);
        let ev = control_aspect_event(
            "/controls/faders/4/led",
            &json!({"mode": "static", "color": "#3366ff", "brightness": 70}),
        )
        .unwrap();
        assert_eq!(ev.subject(), "deck/control/faders.4/led");
        let ev =
            control_aspect_event("/controls/rollers/1/led", &json!({"color": "#ff00ff"})).unwrap();
        assert_eq!(ev.subject(), "deck/control/rollers.1/led");
        // backlight (screen brightness) paths
        let ev = control_aspect_event("/controls/keys/3/brightness", &json!(42)).unwrap();
        assert_eq!(ev.subject(), "deck/control/keys.3/backlight");
        assert_eq!(ev.wire()["payload"]["key"], 3);
        assert_eq!(ev.wire()["payload"]["brightness"], 42);
        topics::validate_topic(ev.subject()).unwrap();
        let ev = control_aspect_event("/controls/dial/brightness", &json!(66)).unwrap();
        assert_eq!(ev.subject(), "deck/control/dial/backlight");
        assert_eq!(ev.wire()["payload"]["brightness"], 66);
        // everything else: no topic event
        for other in [
            "/controls/keys/3/image",
            "/controls/keys/3/label",
            "/controls/panel/image",
            "/controls/dial/image",
            "/controls/knobs/0/value",
            "/controls/knobs/3/led", // out of range: no topic
            "/controls/keys/15/brightness",
            "/controls/base/brightness",
            "/settings/x",
        ] {
            assert!(control_aspect_event(other, &json!(1)).is_none(), "{other}");
        }
    }

    #[test]
    fn device_event_helper_builds_valid_topics() {
        let ev = device_event(
            "virtual-0102",
            "connected",
            json!({"device": "virtual:/tmp/v.sock"}),
        );
        assert_eq!(ev.subject(), "deck/device/virtual-0102/connected");
        topics::validate_topic(ev.subject()).unwrap();
    }

    #[test]
    fn device_event_survives_a_path_fallback_serial() {
        // DS-134: a wedged module whose USB serial is unreadable is identified by its
        // OS path (enumerate::module_id_for), e.g. `3-2.2.2:1.0`. `.` separates topic
        // segments and `:` is not a valid segment char, so the raw path must never reach
        // the topic — it used to panic the ds-device thread (debug_assert) and kill the
        // daemon (SALON-003, 19:57:09).
        for serial in ["3-2.2.2:1.0", "/dev/bus/usb/003/016", "a/b*c.d:e"] {
            let ev = device_event(serial, "connected", json!({}));
            let topic = ev.subject();
            topics::validate_topic(topic)
                .unwrap_or_else(|e| panic!("{serial:?} -> {topic:?}: {e}"));
            assert_eq!(
                topic,
                format!(
                    "deck/device/{}/connected",
                    topics::topic_safe_serial(serial)
                )
            );
            assert!(topic.starts_with("deck/device/"));
            assert!(topic.ends_with("/connected"));
            // exactly 4 segments: deck / device / serial / event
            assert_eq!(topics::segments(topic).len(), 4, "{topic:?}");
        }
        // real serials pass through unchanged
        assert_eq!(
            topics::topic_safe_serial("MHKB03AA221252301767"),
            "MHKB03AA221252301767"
        );
        assert_eq!(topics::topic_safe_serial("virtual-01fe"), "virtual-01fe");
        assert_eq!(topics::topic_safe_serial("3-2.2.2:1.0"), "3-2_2_2_1_0");
        // the sanitized serial is also a legal /devices/<serial> state path segment
        assert!(Path::parse(&format!(
            "/devices/{}",
            topics::topic_safe_serial("3-2.2.2:1.0")
        ))
        .is_ok());
    }
}
