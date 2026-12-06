//! DS-159 integration tests: boot a **private** ds-vdev + the real `ds-daemon
//! --preview` on a temp dir, then drive the placement lifecycle through the vdev ctl
//! (`move`, `orientation`, `replug`) and assert the ambilight selectors re-resolve
//! live and the LED/backlight writes follow the new placement.
//!
//! Skips cleanly when the `ds-daemon` binary is not built next to the workspace
//! target dir, so `cargo test --workspace` stays green in CI.

use ds_ambilight::pipeline::frame_module_rot;
use ds_ambilight::selector::{Order, SelKind, Selector};
use ds_ambilight::{Brightness, Config, Pipeline, Region, RegionMode, ScreenCfg, SourceKind};
use ds_ipc::frames::limits::MAX_PAYLOAD_BYTES;
use ds_ipc::frames::{write_frame, Frame, FrameFormat, FrameMeta, DSCTL_MAGIC};
use ds_vdev::{HubConfig, VdevServer};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn daemon_bin() -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug/ds-daemon")
        .canonicalize()
        .ok()?;
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

struct DaemonChild {
    child: Child,
    data_dir: PathBuf,
    stderr_log: PathBuf,
}

impl DaemonChild {
    fn start(data_dir: &Path, device: &str) -> Self {
        std::fs::create_dir_all(data_dir).unwrap();
        let stderr_log = data_dir.join("daemon.stderr.log");
        let stderr = std::fs::File::create(&stderr_log).unwrap();
        let child = Command::new(daemon_bin().expect("checked by caller"))
            .args([
                "run",
                "--device",
                device,
                "--data-dir",
                &data_dir.display().to_string(),
                "--preview",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr))
            .spawn()
            .expect("spawn ds-daemon");
        Self {
            child,
            data_dir: data_dir.to_path_buf(),
            stderr_log,
        }
    }

    fn wait_ready(&mut self, timeout: Duration) {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if UnixStream::connect(self.data_dir.join("daemon.sock")).is_ok()
                && self.data_dir.join("http.port").exists()
            {
                return;
            }
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!(
                    "ds-daemon exited early with {status}; stderr:\n{}",
                    std::fs::read_to_string(&self.stderr_log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "ds-daemon not ready within {timeout:?}; stderr:\n{}",
            std::fs::read_to_string(&self.stderr_log).unwrap_or_default()
        );
    }

    fn stop(&mut self) {
        if self.child.try_wait().unwrap().is_some() {
            return;
        }
        let pid = self.child.id();
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if self.child.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
    }
}

impl Drop for DaemonChild {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Boot a private vdev + daemon pair on a temp dir.
struct Stack {
    _tmp: tempfile::TempDir,
    vdev_sock: PathBuf,
    _vdev: VdevServer,
    daemon: DaemonChild,
}

impl Stack {
    fn start() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let vdev_sock = tmp.path().join("vdev.sock");
        let vdev = VdevServer::start(&vdev_sock, HubConfig::default()).unwrap();
        let data_dir = tmp.path().join("data");
        let mut daemon = DaemonChild::start(&data_dir, &format!("virtual:{}", vdev_sock.display()));
        daemon.wait_ready(Duration::from_secs(15));
        Self {
            _tmp: tmp,
            vdev_sock,
            _vdev: vdev,
            daemon,
        }
    }

    fn dir(&self) -> PathBuf {
        self.daemon.data_dir.clone()
    }

    fn port(&self) -> u16 {
        std::fs::read_to_string(self.dir().join("http.port"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
}

fn connect_client(dir: &Path) -> ds_client::Client {
    let mut c = ds_client::Client::connect(&dir.join("daemon.sock")).expect("connect");
    c.hello("ds-ambilight-itest").expect("hello");
    c.authenticate_token_file(Some(&dir.join("token")))
        .expect("auth");
    c
}

fn get_value(c: &mut ds_client::Client, path: &str) -> Option<Value> {
    c.get(path, None)
        .ok()
        .and_then(|r| r.get("result").and_then(|res| res.get("value")).cloned())
}

fn get_devices(c: &mut ds_client::Client) -> Value {
    get_value(c, "/devices").expect("get /devices")
}

fn solid_png(w: u32, h: u32, left: [u8; 3], right: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, _| {
        if x < w / 2 {
            image::Rgb(left)
        } else {
            image::Rgb(right)
        }
    });
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .unwrap();
    buf.into_inner()
}

/// Push one wire frame to a stream target and wait for its ack (DS-032 stream plane).
fn push_stream_frame(
    dir: &Path,
    target: &str,
    png: &[u8],
    w: u32,
    h: u32,
    seq: u64,
) -> Result<(), String> {
    let mut s = UnixStream::connect(dir.join("stream.sock")).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut reader = BufReader::new(s.try_clone().map_err(|e| e.to_string())?);
    s.write_all(DSCTL_MAGIC).map_err(|e| e.to_string())?;
    let open = json!({"op": "stream-open", "target": target, "credits": 8});
    s.write_all(open.to_string().as_bytes())
        .map_err(|e| e.to_string())?;
    s.write_all(b"\n").map_err(|e| e.to_string())?;
    loop {
        let mut magic = [0u8; 6];
        reader.read_exact(&mut magic).map_err(|e| e.to_string())?;
        if &magic != DSCTL_MAGIC {
            return Err(format!("expected DSctl, got {magic:?}"));
        }
        let mut line = String::new();
        reader.read_line(&mut line).map_err(|e| e.to_string())?;
        let msg: Value = serde_json::from_str(line.trim()).map_err(|e| e.to_string())?;
        if msg.get("op").and_then(Value::as_str) == Some("stream-credit")
            && msg.get("target").and_then(Value::as_str) == Some(target)
        {
            break;
        }
        if msg.get("ok") == Some(&Value::Bool(false)) {
            return Err(format!("stream-open refused: {msg}"));
        }
    }
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let meta = FrameMeta {
        target: target.to_string(),
        seq,
        ts_ms,
        format: FrameFormat::Png,
        w: Some(w),
        h: Some(h),
        frames: Some(1),
        fps: None,
        loop_: None,
        crc32: 0,
        max_payload_bytes: MAX_PAYLOAD_BYTES as u32,
    };
    let frame = Frame::new(meta, png);
    write_frame(&mut s, &frame).map_err(|e| e.message)?;
    loop {
        let mut magic = [0u8; 6];
        reader.read_exact(&mut magic).map_err(|e| e.to_string())?;
        let mut line = String::new();
        reader.read_line(&mut line).map_err(|e| e.to_string())?;
        let msg: Value = serde_json::from_str(line.trim()).map_err(|e| e.to_string())?;
        if msg.get("op").and_then(Value::as_str) == Some("stream-ack") {
            return Ok(());
        }
        if msg.get("ok") == Some(&Value::Bool(false)) {
            return Err(format!("frame refused: {msg}"));
        }
    }
}

fn color_of(v: &Value) -> Option<(u8, u8, u8)> {
    let s = v.get("color")?.as_str()?;
    let h = s.strip_prefix('#')?;
    let n = u32::from_str_radix(h, 16).ok()?;
    Some((
        ((n >> 16) & 0xff) as u8,
        ((n >> 8) & 0xff) as u8,
        (n & 0xff) as u8,
    ))
}

fn close(a: (u8, u8, u8), b: (u8, u8, u8), tol: u8) -> bool {
    a.0.abs_diff(b.0) <= tol && a.1.abs_diff(b.1) <= tol && a.2.abs_diff(b.2) <= tol
}

fn selector(kind: SelKind, slot: Option<&str>, order: Option<Order>) -> Selector {
    Selector {
        kind,
        slot: slot.map(str::to_string),
        order,
        palette: None,
        source_region: None,
    }
}

/// The test config: base LED from the whole panel (dominant), a 3-band across the
/// knob ring ordered by grid x, and the keys screen backlights pinned to slot 2-3.
fn test_config(port: u16) -> Config {
    let cfg = Config {
        source: SourceKind::ScreenFrames,
        screen: ScreenCfg::default(),
        preview_port: Some(port),
        poll_hz: 10.0,
        targets: vec!["keys".into()],
        assignments: vec![
            Region {
                frame: "keys".into(),
                rect: [0.0, 0.0, 1.0, 1.0],
                mode: RegionMode::Dominant,
                columns: 1,
                brightness: Brightness::Luminance,
                controls: vec![],
                selector: Some(selector(SelKind::Base, None, None)),
            },
            Region {
                frame: "keys".into(),
                rect: [0.0, 0.0, 1.0, 1.0],
                mode: RegionMode::Band,
                columns: 5,
                brightness: Brightness::Peak,
                controls: vec![],
                selector: Some(selector(SelKind::Faders, None, Some(Order::ByGridX))),
            },
            Region {
                frame: "keys".into(),
                rect: [0.0, 0.0, 1.0, 1.0],
                mode: RegionMode::Average,
                columns: 1,
                brightness: Brightness::Luminance,
                controls: vec![],
                selector: Some(selector(SelKind::Keys, Some("2-3"), None)),
            },
            Region {
                frame: "keys".into(),
                rect: [0.0, 0.0, 1.0, 1.0],
                mode: RegionMode::Band,
                columns: 3,
                brightness: Brightness::Peak,
                controls: vec![],
                selector: Some(selector(SelKind::Knobs, None, None)),
            },
        ],
        smoothing_alpha: 0.35,
        jump_threshold: 60,
        change_threshold: 8,
        min_led_brightness: 4,
        min_screen_brightness: 18,
        screen_backlight_paths: vec![],
        writer_hz: 20.0,
        max_sets_per_frame: 24,
        max_writes_per_sec: 10,
        watch: Default::default(),
        brightness_step: 5,
        brightness_min_delta: 2,
        brightness_hysteresis: 2,
        camera: Default::default(),
    };
    cfg.validate().unwrap();
    cfg
}

/// Wait until `pipeline.placement_version()` exceeds `min` (a pooled resync landed).
fn wait_version(pipeline: &Pipeline, min: u64, timeout: Duration) -> u64 {
    let start = Instant::now();
    while start.elapsed() < timeout {
        let v = pipeline.placement_version();
        if v > min {
            return v;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("placement version did not exceed {min} within {timeout:?}");
}

/// Wait until the pipeline's live placement map satisfies `pred` (the boot-time solve
/// may already be in the initial snapshot, so poll the map — not just the version).
fn wait_map(
    pipeline: &Pipeline,
    timeout: Duration,
    pred: impl Fn(&ds_ambilight::PlacementMap) -> bool,
) {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if pred(&pipeline.placement_map()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("placement map condition not met within {timeout:?}");
}

/// Wait until `get /devices` satisfies `pred`.
fn wait_devices(
    c: &mut ds_client::Client,
    timeout: Duration,
    pred: impl Fn(&Value) -> bool,
) -> Value {
    let start = Instant::now();
    while start.elapsed() < timeout {
        let d = get_devices(c);
        if pred(&d) {
            return d;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("condition on /devices not met within {timeout:?}");
}

/// Serialize the integration tests in this binary: the DS-165 storm test installs a
/// capture sink on the GLOBAL logger, so no other test may run concurrently with it.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn serial_of(devs: &Value, kind: &str) -> String {
    devs.as_object()
        .unwrap()
        .iter()
        .find(|(_, d)| d["kind"].as_str() == Some(kind))
        .map(|(s, _)| s.clone())
        .unwrap_or_else(|| panic!("no {kind} in /devices"))
}

async fn tick_and_drain(pipeline: &mut Pipeline) -> (usize, usize) {
    let plan = pipeline.tick_once().await.expect("tick");
    let leds = plan.leds.len() + plan.backlights.len();
    let w = pipeline.writer();
    let n = tokio::task::spawn_blocking(move || w.drain_once())
        .await
        .expect("join")
        .expect("drain");
    (n, leds)
}

/// Tick+drain until the offered plan carries at least `min_offers` targets (the
/// /preview/ws frame op only serves a frame after the daemon's writer SENT it to the
/// device, so the first tick after a push can legitimately see no frame yet).
async fn tick_until_offers(pipeline: &mut Pipeline, min_offers: usize) -> (usize, usize) {
    let mut last = (0, 0);
    for _attempt in 0..12 {
        last = tick_and_drain(pipeline).await;
        if last.1 >= min_offers {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    last
}

#[tokio::test(flavor = "multi_thread")]
async fn selectors_resolve_and_drive_leds_end_to_end() {
    let _serial = SERIAL.lock().await;
    let Some(_bin) = daemon_bin() else {
        eprintln!("skip: target/debug/ds-daemon not built");
        return;
    };
    let stack = Stack::start();
    let dir = stack.dir();
    let port = stack.port();

    // push a solid warm frame to the panel so /preview/ws frame has something
    let warm: (u8, u8, u8) = (200, 60, 40);
    push_stream_frame(
        &dir,
        "keys",
        &solid_png(480, 272, [warm.0, warm.1, warm.2], [warm.0, warm.1, warm.2]),
        480,
        272,
        9001,
    )
    .unwrap();

    let cfg = test_config(port);
    let mut pipeline = Pipeline::new(cfg, &dir.join("daemon.sock"), &dir.join("token")).unwrap();

    // placement is solved by the daemon shortly after boot; wait for the faders
    // placement to land (placement event -> pooled resync -> version bump), then
    // tick so the pipeline re-resolves the selectors
    wait_map(&pipeline, Duration::from_secs(6), |m| {
        m.devices
            .values()
            .any(|d| d.kind == "faders" && d.placement.is_some())
    });
    let (n, offers) = tick_until_offers(&mut pipeline, 6).await;
    assert!(
        offers >= 6,
        "expected >= 6 led offers once the frame is served, got {offers}"
    );
    let paths = pipeline.resolved_paths();

    // base -> /controls/base/led; faders (placed at (4,0) rot 180, ordered by grid x)
    // -> faders/4..0 (rot 180 mirrors the local row); keys pinned at 2-3 -> 15 paths;
    // knobs unplaced in the reference seating -> unresolved
    assert_eq!(
        paths[0].as_ref().unwrap().as_slice(),
        ["/controls/base/led"]
    );
    let faders: Vec<&str> = paths[1]
        .as_ref()
        .unwrap()
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(
        faders,
        vec![
            "/controls/faders/4/led",
            "/controls/faders/3/led",
            "/controls/faders/2/led",
            "/controls/faders/1/led",
            "/controls/faders/0/led"
        ],
        "by_grid_x with rot 180 orders leftmost grid cell first"
    );
    assert_eq!(
        paths[2].as_ref().unwrap().len(),
        15,
        "keys selector -> 15 brightness paths"
    );
    assert!(
        paths[3].is_none(),
        "knobs unplaced in the reference seating -> unresolved"
    );

    assert!(n >= 6, "base + 5 fader leds written, got {n}");

    let mut c = connect_client(&dir);
    let base = get_value(&mut c, "/controls/base/led").expect("base/led written");
    let rgb = color_of(&base).expect("color");
    assert!(close(rgb, warm, 24), "base led {rgb:?} vs warm {warm:?}");
    for i in 0..5 {
        let v = get_value(&mut c, &format!("/controls/faders/{i}/led")).expect("fader led");
        let rgb = color_of(&v).expect("color");
        assert!(close(rgb, warm, 24), "faders/{i}/led {rgb:?} vs {warm:?}");
    }
    // keys backlights (selector kind keys) written as numeric brightness
    let k0 = get_value(&mut c, "/controls/keys/0/brightness").expect("keys/0/brightness");
    assert!(k0.as_u64().is_some_and(|v| (15..=100).contains(&v)), "{k0}");

    // DS-181: by_grid_x + band now maps FACING bands (keys sits at rot 90 in the
    // default seating, so facing band 0 = raw BOTTOM strip). Top blue / bottom red:
    // band 0 (leftmost grid cell = faders/4) reads the raw bottom = red.
    push_stream_frame(
        &dir,
        "keys",
        &stripes_png(480, 272, &[[30, 30, 220], [220, 30, 30]]),
        480,
        272,
        9002,
    )
    .unwrap();
    let mut ok = false;
    for _attempt in 0..10 {
        tick_and_drain(&mut pipeline).await;
        let mut c2 = connect_client(&dir);
        let left = color_of(&get_value(&mut c2, "/controls/faders/4/led").unwrap()).unwrap();
        let right = color_of(&get_value(&mut c2, "/controls/faders/0/led").unwrap()).unwrap();
        if left.0 > 150 && left.2 < 90 && right.2 > 150 && right.0 < 90 {
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert!(
        ok,
        "fader band did not split facing-left/right after frame change"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn placement_move_orientation_replug_remap_selectors_live() {
    let _serial = SERIAL.lock().await;
    let Some(_bin) = daemon_bin() else {
        eprintln!("skip: target/debug/ds-daemon not built");
        return;
    };
    let stack = Stack::start();
    let dir = stack.dir();
    let port = stack.port();

    let warm: (u8, u8, u8) = (200, 60, 40);
    push_stream_frame(
        &dir,
        "keys",
        &solid_png(480, 272, [warm.0, warm.1, warm.2], [warm.0, warm.1, warm.2]),
        480,
        272,
        9101,
    )
    .unwrap();

    let cfg = test_config(port);
    let mut pipeline = Pipeline::new(cfg, &dir.join("daemon.sock"), &dir.join("token")).unwrap();
    let mut c = connect_client(&dir);

    let keys_serial = serial_of(&get_devices(&mut c), "keys");
    let knobs_serial = serial_of(&get_devices(&mut c), "knobs");
    let faders_serial = serial_of(&get_devices(&mut c), "faders");

    // wait until the daemon has solved placement for keys+faders (boot-time async
    // solve; poll the live map — the initial snapshot may already carry it)
    wait_map(&pipeline, Duration::from_secs(6), |m| {
        let k = m.devices.values().find(|d| d.kind == "keys");
        let f = m.devices.values().find(|d| d.kind == "faders");
        k.is_some_and(|d| d.placement.is_some()) && f.is_some_and(|d| d.placement.is_some())
    });
    tick_and_drain(&mut pipeline).await;
    // version baseline AFTER the boot settle (the pooler resyncs once at startup)
    let v0 = pipeline.placement_version();
    // initial: base, keys@2-3 pinned (15), faders (5); knobs unplaced -> unresolved
    assert_eq!(pipeline.resolved_paths()[0].as_ref().unwrap().len(), 1);
    assert_eq!(pipeline.resolved_paths()[2].as_ref().unwrap().len(), 15);
    assert_eq!(pipeline.resolved_paths()[1].as_ref().unwrap().len(), 5);
    assert!(pipeline.resolved_paths()[3].is_none());

    // ORIENTATION vertical: the grid transposes deck-wide to 4x6; selectors re-resolve
    ds_vdev::ctl::request(&stack.vdev_sock, "orientation vertical").unwrap();
    wait_devices(&mut c, Duration::from_secs(6), |d| {
        d.as_object()
            .unwrap()
            .values()
            .any(|x| x["kind"] == json!("m0-base") && x["orientation"] == json!("vertical"))
    });
    let v1 = wait_version(&pipeline, v0, Duration::from_secs(6));
    tick_and_drain(&mut pipeline).await;
    {
        let map = pipeline.placement_map();
        assert_eq!(map.orientation(), Some("vertical"));
        let kp = map.devices[&knobs_serial].placement.as_ref();
        let fp = map.devices[&faders_serial]
            .placement
            .as_ref()
            .expect("faders placed");
        assert_eq!((fp.cols, fp.rows), (4, 6), "vertical grid is 4x6: {fp:?}");
        let _ = kp;
    }
    assert!(
        pipeline.resolved_paths()[2].is_some(),
        "keys pinned selector still resolves on vertical (slot unchanged)"
    );
    assert_eq!(pipeline.resolved_paths()[1].as_ref().unwrap().len(), 5);

    // back to horizontal
    ds_vdev::ctl::request(&stack.vdev_sock, "orientation horizontal").unwrap();
    wait_devices(&mut c, Duration::from_secs(6), |d| {
        d.as_object()
            .unwrap()
            .values()
            .any(|x| x["kind"] == json!("m0-base") && x["orientation"] == json!("horizontal"))
    });
    let _v2 = wait_version(&pipeline, v1, Duration::from_secs(6));
    tick_and_drain(&mut pipeline).await;

    // MOVE keys to another connector (proven seating keys@3-1, which also frees the
    // grid so knobs@1-2-3 becomes placeable): the pinned keys selector drops, the
    // knobs selector appears, faders drops out (overlap)
    let reply = ds_vdev::ctl::request(&stack.vdev_sock, "move keys 3-1").unwrap();
    assert!(reply[0].contains("slot=3-1"), "{reply:?}");
    wait_devices(&mut c, Duration::from_secs(6), |d| {
        d[keys_serial.as_str()]["slot"] == json!("3-1")
            && d[keys_serial.as_str()]["placement"].is_object()
            && d[knobs_serial.as_str()]["placement"].is_object()
    });
    // wait for the PIPELINE's pooled map to carry the moved keys + solved knobs
    // (a version bump alone may be a pre-move publish — DS-165 quiet-window pool)
    wait_map(&pipeline, Duration::from_secs(6), |m| {
        let k = &m.devices[&keys_serial];
        k.slot.as_deref() == Some("3-1")
            && k.placement.is_some()
            && m.devices[&knobs_serial].placement.is_some()
    });
    let _v3 = pipeline.placement_version();
    tick_and_drain(&mut pipeline).await;
    assert!(
        pipeline.resolved_paths()[2].is_none(),
        "pinned keys@2-3 selector must be unresolved after the move: {:?}",
        pipeline.resolved_paths()[2]
    );
    assert_eq!(
        pipeline.resolved_paths()[3].as_ref().unwrap().len(),
        3,
        "knobs selector appears once the move frees the grid"
    );
    assert!(
        pipeline.resolved_paths()[1].is_none(),
        "faders overlap after the move -> unresolved"
    );

    // LED writes follow the new placement: new frame colour lands on the knobs ring
    // (retry: /preview/ws serves the frame only after the daemon SENT it to the device)
    let blue: (u8, u8, u8) = (40, 60, 200);
    push_stream_frame(
        &dir,
        "keys",
        &solid_png(480, 272, [blue.0, blue.1, blue.2], [blue.0, blue.1, blue.2]),
        480,
        272,
        9102,
    )
    .unwrap();
    let mut blue_ok = false;
    for _attempt in 0..12 {
        tick_and_drain(&mut pipeline).await;
        let mut c2 = connect_client(&dir);
        let k0 = color_of(&get_value(&mut c2, "/controls/knobs/0/led").unwrap()).unwrap();
        if close(k0, blue, 24) {
            blue_ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert!(
        blue_ok,
        "knobs/0/led should follow the new frame {blue:?} after the move"
    );

    // move keys BACK to 2-3: the pinned selector resolves again, knobs drops
    ds_vdev::ctl::request(&stack.vdev_sock, "move keys 2-3").unwrap();
    wait_devices(&mut c, Duration::from_secs(6), |d| {
        d[keys_serial.as_str()]["slot"] == json!("2-3")
            && d[keys_serial.as_str()]["placement"].is_object()
    });
    wait_map(&pipeline, Duration::from_secs(6), |m| {
        let k = &m.devices[&keys_serial];
        k.slot.as_deref() == Some("2-3") && k.placement.is_some()
    });
    let v4 = pipeline.placement_version();
    tick_and_drain(&mut pipeline).await;
    assert_eq!(
        pipeline.resolved_paths()[2].as_ref().unwrap().len(),
        15,
        "pinned keys@2-3 selector resolves again after moving back"
    );
    assert!(
        pipeline.resolved_paths()[3].is_none(),
        "knobs unplaced again"
    );

    // REPLUG: modules drop to disconnected and come back; the pooled resync follows
    ds_vdev::ctl::request(&stack.vdev_sock, "replug").unwrap();
    wait_devices(&mut c, Duration::from_secs(10), |d| {
        d[keys_serial.as_str()]["connection"] == json!("connected")
            && d[keys_serial.as_str()]["placement"].is_object()
            && d[faders_serial.as_str()]["placement"].is_object()
    });
    wait_version(
        &pipeline,
        v4.max(pipeline.placement_version()),
        Duration::from_secs(10),
    );
    // after the flap settled, the selectors resolve again (stale state dropped)
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        tick_and_drain(&mut pipeline).await;
        let p = pipeline.resolved_paths();
        if p[2].is_some() && p[1].is_some() {
            break;
        }
        if Instant::now() > deadline {
            panic!("selectors did not re-resolve after replug: {p:?}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(pipeline.resolved_paths()[2].as_ref().unwrap().len(), 15);
    assert_eq!(pipeline.resolved_paths()[1].as_ref().unwrap().len(), 5);
}

/// DS-165 storm test: on a PRIVATE vdev + daemon, fire 100 rapid `move` events and
/// assert (a) the 75 ms pool coalesces them into ~1 resync / <= 2 re-resolves,
/// (b) change-only logging emits 0 info lines for a burst of 50 identical events,
/// (c) the writer's hard per-second cap drops (and counts) excess writes instead of
/// turning a flapping placement into a write storm.
#[tokio::test(flavor = "multi_thread")]
async fn event_storm_is_pooled_change_only_and_capped_ds165() {
    let _serial = SERIAL.lock().await;
    let Some(_bin) = daemon_bin() else {
        eprintln!("skip: target/debug/ds-daemon not built");
        return;
    };
    let stack = Stack::start();
    let dir = stack.dir();
    let port = stack.port();

    // capture the GLOBAL logger at info level for the change-only assertions
    let lines: Arc<Mutex<Vec<(ds_ambilight::log::Level, String)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let l2 = lines.clone();
    let g = ds_ambilight::log::global();
    g.set_level(ds_ambilight::log::Level::Info);
    g.set_sink(Box::new(move |lvl, msg| {
        l2.lock().unwrap().push((lvl, msg.to_string()));
    }));

    let warm: (u8, u8, u8) = (200, 60, 40);
    push_stream_frame(
        &dir,
        "keys",
        &solid_png(480, 272, [warm.0, warm.1, warm.2], [warm.0, warm.1, warm.2]),
        480,
        272,
        9301,
    )
    .unwrap();

    let mut cfg = test_config(port);
    cfg.max_writes_per_sec = 2; // tight cap to prove the storm guard
    let mut pipeline = Pipeline::new(cfg, &dir.join("daemon.sock"), &dir.join("token")).unwrap();

    // let the boot-time placement settle, then tick so selectors resolve once
    wait_map(&pipeline, Duration::from_secs(6), |m| {
        m.devices
            .values()
            .any(|d| d.kind == "faders" && d.placement.is_some())
    });
    tick_and_drain(&mut pipeline).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    tick_and_drain(&mut pipeline).await;

    // ---- phase 1: 100 rapid placement events, alternating slots, ending where we
    // started (2-3). The 75 ms quiet-window pool must coalesce them into ~1 resync,
    // and with no net map change, change-only logging emits no info lines. ----
    let rc0 = pipeline.resolve_count;
    lines.lock().unwrap().clear();
    for i in 0..100 {
        let slot = if i % 2 == 0 { "3-1" } else { "2-3" };
        ds_vdev::ctl::request(&stack.vdev_sock, &format!("move keys {slot}")).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(1200)).await; // pool window + resync
    for _ in 0..3 {
        tick_and_drain(&mut pipeline).await;
    }
    let rc1 = pipeline.resolve_count;
    {
        let ls = lines.lock().unwrap();
        let info_n = ls
            .iter()
            .filter(|(l, _)| *l == ds_ambilight::log::Level::Info)
            .count();
        let dbg_n = ls
            .iter()
            .filter(|(l, _)| *l == ds_ambilight::log::Level::Debug)
            .count();
        assert!(
            rc1 - rc0 <= 3,
            "100 rapid move events -> {} re-resolves (75 ms pool must coalesce; a split burst may add one)",
            rc1 - rc0
        );
        assert_eq!(dbg_n, 0, "info level must not emit per-event debug lines");
        assert!(
            info_n <= 4,
            "change-only logging: 100 events must not log per-event ({info_n} info lines): {ls:?}"
        );
    }

    // ---- phase 2: 50 IDENTICAL placement events -> exactly <=1 re-resolve per pool
    // window and exactly 0 info lines (the map cannot change). ----
    let rc0 = pipeline.resolve_count;
    lines.lock().unwrap().clear();
    for _ in 0..50 {
        ds_vdev::ctl::request(&stack.vdev_sock, "move keys 2-3").unwrap();
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    for _ in 0..3 {
        tick_and_drain(&mut pipeline).await;
    }
    let rc1 = pipeline.resolve_count;
    {
        let ls = lines.lock().unwrap();
        let info_n = ls
            .iter()
            .filter(|(l, _)| *l == ds_ambilight::log::Level::Info)
            .count();
        assert!(
            rc1 - rc0 <= 1,
            "50 identical events -> {} re-resolves (want <= 1 per pool window)",
            rc1 - rc0
        );
        assert_eq!(
            info_n, 0,
            "burst of identical placement events must log 0 lines at info: {ls:?}"
        );
    }

    // ---- phase 3: writer hard cap. One real move (placement changes -> invalidate),
    // then rapid drains: with max_writes_per_sec = 2 the rolling 1 s window allows
    // at most 2 set ops and the rest must be dropped+counted, not written. ----
    let mut c = connect_client(&dir);
    let keys_serial = serial_of(&get_devices(&mut c), "keys");
    ds_vdev::ctl::request(&stack.vdev_sock, "move keys 3-1").unwrap();
    wait_devices(&mut c, Duration::from_secs(6), |d| {
        d[keys_serial.as_str()]["slot"] == json!("3-1")
            && d[keys_serial.as_str()]["placement"].is_object()
    });
    let v0 = pipeline.placement_version();
    let _v1 = wait_version(&pipeline, v0, Duration::from_secs(6));
    let w = pipeline.writer();
    let (sets0, dropped0) = (w.counters().1, w.dropped_writes());
    for _ in 0..4 {
        tick_and_drain(&mut pipeline).await;
    }
    let (sets1, dropped1) = (w.counters().1, w.dropped_writes());
    let sets_delta = sets1 - sets0;
    let dropped_delta = dropped1 - dropped0;
    assert!(
        sets_delta <= 4,
        "write cap 2/s: 4 rapid drains wrote {sets_delta} ops (cap straddle tolerance 2x)"
    );
    assert!(
        dropped_delta > 0,
        "write cap must drop+count excess writes (dropped delta {dropped_delta})"
    );
    // the daemon must still be healthy: a get works and the LED state path exists
    let base = get_value(&mut c, "/controls/base/led");
    assert!(
        base.is_some(),
        "base/led still written after the capped storm"
    );
}

/// DS-180: a `/controls` image **state** change (no stream push) must flow
/// state -> frame op (state fallback) -> helper sample -> LED write. First set a
/// solid red panel image through the control socket, run the pipeline, assert
/// /controls/base/led converges to red within ~2 s; then set blue and assert it
/// follows. A variant pushes a green stream frame FIRST, proving a streamed
/// last_frame does not shadow later state changes.
async fn state_image_drives_led(stack_dir: &Path, port: u16, pre_push: Option<(u8, u8, u8)>) {
    let dir = stack_dir;
    let cfg = test_config(port);
    let mut pipeline = Pipeline::new(cfg, &dir.join("daemon.sock"), &dir.join("token")).unwrap();
    wait_map(&pipeline, Duration::from_secs(6), |m| {
        m.devices
            .values()
            .any(|d| d.kind == "faders" && d.placement.is_some())
    });
    if let Some(g) = pre_push {
        push_stream_frame(
            dir,
            "keys",
            &solid_png(480, 272, [g.0, g.1, g.2], [g.0, g.1, g.2]),
            480,
            272,
            9301,
        )
        .unwrap();
    }
    let mut c = connect_client(dir);

    for (name, rgb) in [("red", (255u8, 0u8, 0u8)), ("blue", (0u8, 0u8, 255u8))] {
        let png = dir.join(format!("ds180-{name}.png"));
        std::fs::write(
            &png,
            solid_png(480, 272, [rgb.0, rgb.1, rgb.2], [rgb.0, rgb.1, rgb.2]),
        )
        .unwrap();
        let r = c
            .set(
                json!([{"op": "set", "path": "/controls/panel/image",
                        "value": {"kind": "file", "path": png.display().to_string()}}]),
                None,
            )
            .unwrap();
        assert_eq!(
            r.get("ok"),
            Some(&Value::Bool(true)),
            "set panel image: {r}"
        );

        // tick+drain until /controls/base/led converges to the colour (~2 s budget)
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got = None;
        while Instant::now() < deadline {
            tick_and_drain(&mut pipeline).await;
            let mut c2 = connect_client(dir);
            if let Some(v) = get_value(&mut c2, "/controls/base/led") {
                if let Some(px) = color_of(&v) {
                    if close(px, rgb, 48) {
                        got = Some(px);
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            got.is_some(),
            "DS-180: base/led did not converge to {name} {rgb:?} within 2 s of the state image change (pre_push={pre_push:?})"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn state_panel_image_change_drives_base_led() {
    let _serial = SERIAL.lock().await;
    let Some(_bin) = daemon_bin() else {
        eprintln!("skip: target/debug/ds-daemon not built");
        return;
    };
    let stack = Stack::start();
    state_image_drives_led(&stack.dir(), stack.port(), None).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn state_panel_image_change_wins_over_prior_stream_push() {
    let _serial = SERIAL.lock().await;
    let Some(_bin) = daemon_bin() else {
        eprintln!("skip: target/debug/ds-daemon not built");
        return;
    };
    let stack = Stack::start();
    // a stream push first: the frame service now has a last_frame for the panel —
    // the state change must still win (the pushed green must NOT stick)
    state_image_drives_led(&stack.dir(), stack.port(), Some((0, 200, 0))).await;
}

/// DS-181: horizontal-strip PNG, band i (of n, top to bottom) = bands[i].
fn stripes_png(w: u32, h: u32, bands: &[[u8; 3]]) -> Vec<u8> {
    let n = bands.len() as u32;
    let img = image::RgbImage::from_fn(w, h, |_x, y| {
        let i = ((y * n) / h).min(n - 1) as usize;
        image::Rgb(bands[i])
    });
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .unwrap();
    buf.into_inner()
}

/// DS-181 config: knobs band by facing grid x from the keys frame, keys screen
/// brightness from the same frame, base LED.
fn ds181_config(port: u16) -> Config {
    let cfg = Config {
        source: SourceKind::ScreenFrames,
        screen: ScreenCfg::default(),
        preview_port: Some(port),
        poll_hz: 10.0,
        targets: vec!["keys".into()],
        assignments: vec![
            Region {
                frame: "keys".into(),
                rect: [0.0, 0.0, 1.0, 1.0],
                mode: RegionMode::Band,
                columns: 1,
                brightness: Brightness::Peak,
                controls: vec![],
                selector: Some(selector(SelKind::Knobs, None, Some(Order::ByGridX))),
            },
            Region {
                frame: "keys".into(),
                rect: [0.0, 0.0, 1.0, 1.0],
                mode: RegionMode::Average,
                columns: 1,
                brightness: Brightness::Luminance,
                controls: vec![],
                selector: Some(selector(SelKind::Keys, None, None)),
            },
            Region {
                frame: "keys".into(),
                rect: [0.0, 0.0, 1.0, 1.0],
                mode: RegionMode::Average,
                columns: 1,
                brightness: Brightness::Luminance,
                controls: vec![],
                selector: Some(selector(SelKind::Base, None, None)),
            },
        ],
        smoothing_alpha: 0.35,
        jump_threshold: 60,
        change_threshold: 8,
        min_led_brightness: 4,
        min_screen_brightness: 18,
        screen_backlight_paths: vec![],
        writer_hz: 20.0,
        max_sets_per_frame: 24,
        max_writes_per_sec: 30, // above the 19-op plan so the invalidate assertion sees all re-writes
        watch: Default::default(),
        brightness_step: 5,
        brightness_min_delta: 2,
        brightness_hysteresis: 2,
        camera: Default::default(),
    };
    cfg.validate().unwrap();
    cfg
}

/// Read /controls/knobs/<i>/led as an rgb triple, None until written.
fn knob_color(c: &mut ds_client::Client, i: usize) -> Option<(u8, u8, u8)> {
    let v = get_value(c, &format!("/controls/knobs/{i}/led"))?;
    color_of(&v)
}

fn knobs_rgb(c: &mut ds_client::Client) -> Option<[(u8, u8, u8); 3]> {
    Some([knob_color(c, 0)?, knob_color(c, 1)?, knob_color(c, 2)?])
}

/// DS-181 integration: with order by_grid_x + band mode, the i-th knob (ordered by
/// facing grid col) gets the i-th of N facing-x bands of the keys frame, mapped into
/// the raw module-local frame via the keys module's rot. A keys rot change (move to
/// another connector) re-resolves AND re-writes (writer invalidated via the rot in
/// the resolve signature): knob bands follow the new rotation, keys brightness paths
/// are re-sent.
#[tokio::test(flavor = "multi_thread")]
async fn ds181_by_grid_x_bands_follow_facing_x_and_survive_keys_rot_change() {
    let _serial = SERIAL.lock().await;
    let Some(_bin) = daemon_bin() else {
        eprintln!("skip: target/debug/ds-daemon not built");
        return;
    };
    let stack = Stack::start();
    let dir = stack.dir();
    let port = stack.port();
    let mut c = connect_client(&dir);

    let keys_serial = serial_of(&get_devices(&mut c), "keys");

    // seat keys at 1-3-1: rot 90, and knobs@1-2-3 becomes placeable at (0,0) rot 0
    ds_vdev::ctl::request(&stack.vdev_sock, "move keys 1-3-1").unwrap();
    wait_devices(&mut c, Duration::from_secs(8), |d| {
        let k = &d[keys_serial.as_str()];
        let kn = d
            .as_object()
            .unwrap()
            .values()
            .find(|x| x["kind"] == json!("knobs"));
        k["slot"] == json!("1-3-1")
            && k["placement"]["rot"] == json!(90)
            && kn.is_some_and(|x| x["placement"].is_object())
    });

    let mut pipeline = Pipeline::new(
        ds181_config(port),
        &dir.join("daemon.sock"),
        &dir.join("token"),
    )
    .unwrap();
    wait_map(&pipeline, Duration::from_secs(8), |m| {
        m.devices
            .values()
            .any(|d| d.kind == "knobs" && d.placement.is_some())
            && frame_module_rot(m, "keys") == 90
    });
    tick_and_drain(&mut pipeline).await;
    // knobs at (0,0) rot 0 -> cells (0,0),(1,0),(2,0); by_grid_x orders knobs/0,1,2
    let rp = pipeline.resolved_paths();
    assert_eq!(
        rp[0].as_ref().unwrap().as_slice(),
        [
            "/controls/knobs/0/led",
            "/controls/knobs/1/led",
            "/controls/knobs/2/led"
        ]
    );
    assert_eq!(rp[1].as_ref().unwrap().len(), 15, "keys brightness paths");

    // frame F: raw horizontal thirds, top RED, middle GREEN, bottom BLUE (480x270 so
    // thirds are exact). At keys rot 90, facing band i maps to raw strip
    // [0, 1-(i+1)/3, 1, 1/3]: band0 = raw BOTTOM third (blue), band2 = raw TOP (red).
    let red: (u8, u8, u8) = (220, 30, 30);
    let green: (u8, u8, u8) = (30, 200, 30);
    let blue: (u8, u8, u8) = (30, 30, 220);
    push_stream_frame(
        &dir,
        "keys",
        &stripes_png(
            480,
            270,
            &[
                [red.0, red.1, red.2],
                [green.0, green.1, green.2],
                [blue.0, blue.1, blue.2],
            ],
        ),
        480,
        270,
        9501,
    )
    .unwrap();
    let mut got = None;
    for _ in 0..12 {
        tick_and_drain(&mut pipeline).await;
        if let Some(g) = knobs_rgb(&mut c) {
            got = Some(g);
            if close(g[0], blue, 30) && close(g[1], green, 30) && close(g[2], red, 30) {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let got = got.expect("knob leds written");
    assert!(
        close(got[0], blue, 30) && close(got[1], green, 30) && close(got[2], red, 30),
        "rot 90: knobs by col must get (blue, green, red) facing bands from the top-down frame, got {got:?}"
    );
    let bri_a = get_value(&mut c, "/controls/keys/0/brightness")
        .and_then(|v| v.as_u64())
        .expect("keys/0/brightness written");

    // ---- keys rot change 90 -> 270 via move to 4-3 (knobs stay placed at (0,0)) ----
    ds_vdev::ctl::request(&stack.vdev_sock, "move keys 4-3").unwrap();
    wait_devices(&mut c, Duration::from_secs(8), |d| {
        let k = &d[keys_serial.as_str()];
        k["slot"] == json!("4-3")
            && k["placement"]["rot"] == json!(270)
            && k["placement"].is_object()
    });
    wait_map(&pipeline, Duration::from_secs(8), |m| {
        frame_module_rot(m, "keys") == 270
            && m.devices
                .values()
                .any(|d| d.kind == "knobs" && d.placement.is_some())
    });
    let rc0 = pipeline.resolve_count;
    let w = pipeline.writer();
    let sets0 = w.counters().1;
    // same frame is still served; tick until the bands follow the NEW rot
    let mut got = None;
    for _ in 0..12 {
        tick_and_drain(&mut pipeline).await;
        if let Some(g) = knobs_rgb(&mut c) {
            got = Some(g);
            // at rot 270, facing band i maps to raw strip [0, i/3, 1, 1/3]:
            // band0 = raw TOP third (red), band2 = raw BOTTOM (blue)
            if close(g[0], red, 30) && close(g[1], green, 30) && close(g[2], blue, 30) {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(
        pipeline.resolve_count > rc0,
        "placement event must re-resolve the selectors"
    );
    let got = got.expect("knob leds written");
    assert!(
        close(got[0], red, 30) && close(got[1], green, 30) && close(got[2], blue, 30),
        "rot 270: bands must follow the rotated frame (red, green, blue), got {got:?}"
    );
    // the writer was invalidated by the rot change (sig includes source rot), so even
    // the unchanged keys brightness paths are re-sent
    let sets1 = w.counters().1;
    assert!(
        sets1 - sets0 >= 15,
        "after the rot change the keys brightness paths must be re-written (invalidate), sets delta {}",
        sets1 - sets0
    );
    let bri_b = get_value(&mut c, "/controls/keys/0/brightness")
        .and_then(|v| v.as_u64())
        .expect("keys/0/brightness still written after rot change");
    assert!(
        (15..=100).contains(&bri_b),
        "keys brightness in range: {bri_b} (phase A was {bri_a})"
    );
}

/// DS-184: a raw rgb24 stripe file stands in for the monitor bottom stripe
/// (test hook DS_AMBILIGHT_SCREEN_CMD/DS_AMBILIGHT_SCREEN_GEOM), fed through the
/// screen source. Config source = "screen", assignments target base (average),
/// knobs (band by_grid_x), dial and keys (average luminance).
fn ds184_screen_config(port: u16) -> Config {
    let mk = |kind: SelKind, order: Option<Order>, mode: RegionMode, bri: Brightness| Region {
        frame: "screen".into(),
        rect: [0.0, 0.0, 1.0, 1.0],
        mode,
        columns: 1,
        brightness: bri,
        controls: vec![],
        selector: Some(selector(kind, None, order)),
    };
    let cfg = Config {
        source: SourceKind::Screen,
        screen: ScreenCfg {
            stripe: 0.08,
            fps: 5,
            width_bands: 0,
            backend: None,
            reprobe_secs: 10,
            black_ticks: 5,
            kwin_method: Default::default(),
            blacklist_secs: 300,
        },
        preview_port: Some(port),
        poll_hz: 10.0,
        targets: vec!["screen".into()],
        assignments: vec![
            mk(SelKind::Base, None, RegionMode::Average, Brightness::Peak),
            mk(
                SelKind::Knobs,
                Some(Order::ByGridX),
                RegionMode::Band,
                Brightness::Peak,
            ),
            mk(
                SelKind::Dial,
                None,
                RegionMode::Average,
                Brightness::Luminance,
            ),
            mk(
                SelKind::Keys,
                None,
                RegionMode::Average,
                Brightness::Luminance,
            ),
        ],
        smoothing_alpha: 0.35,
        jump_threshold: 60,
        change_threshold: 8,
        min_led_brightness: 4,
        min_screen_brightness: 18,
        screen_backlight_paths: vec![],
        writer_hz: 20.0,
        max_sets_per_frame: 24,
        max_writes_per_sec: 30,
        watch: Default::default(),
        brightness_step: 5,
        brightness_min_delta: 2,
        brightness_hysteresis: 2,
        camera: Default::default(),
    };
    cfg.validate().unwrap();
    cfg
}

/// 60x6 rgb24 stripe: left half `left`, right half `right`.
fn stripe_raw(w: u32, h: u32, left: [u8; 3], right: [u8; 3]) -> Vec<u8> {
    let mut v = Vec::with_capacity((w * h * 3) as usize);
    for _y in 0..h {
        for x in 0..w {
            let c = if x < w / 2 { left } else { right };
            v.extend_from_slice(&c);
        }
    }
    v
}

/// DS-184 integration: source "screen" captures the monitor bottom stripe (here a
/// looping raw file via the test hook). base led gets the stripe average, the knob
/// ring gets facing-x bands (deck-left = screen-left), dial + keys brightness are
/// driven by luminance. Rewriting the stripe recolours everything on the next ticks.
#[tokio::test(flavor = "multi_thread")]
async fn ds184_screen_stripe_drives_base_knob_bands_dial_keys() {
    let _serial = SERIAL.lock().await;
    let Some(_bin) = daemon_bin() else {
        eprintln!("skip: target/debug/ds-daemon not built");
        return;
    };
    let stack = Stack::start();
    let dir = stack.dir();
    let port = stack.port();
    let mut c = connect_client(&dir);

    // seat keys at 1-3-1 so the knobs module becomes placeable (same as DS-181 test)
    ds_vdev::ctl::request(&stack.vdev_sock, "move keys 1-3-1").unwrap();
    // dial@1-3-4 has no free cell in this seating; reseat it so SelKind::Dial
    // resolves. Try candidate connectors until keys+knobs+dial are all placed.
    let all_placed = |d: &Value| {
        let o = d.as_object().unwrap();
        let placed = |k: &str| {
            o.values()
                .any(|x| x["kind"] == json!(k) && x["placement"].is_object())
        };
        placed("knobs") && placed("dial") && placed("keys")
    };
    let mut seated = false;
    for slot in ["4-2", "4-4", "3-1", "2-4", "4-1", "1-4", "2-1"] {
        ds_vdev::ctl::request(&stack.vdev_sock, &format!("move dial {slot}")).unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if all_placed(&get_devices(&mut c)) {
                seated = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if seated {
            break;
        }
    }
    assert!(seated, "no dial connector seats keys+knobs+dial together");
    wait_devices(&mut c, Duration::from_secs(25), all_placed);

    // fake screen source: loop the stripe raw file (60x6 rgb24 = 1080 bytes/frame)
    let tmp = tempfile::tempdir().unwrap();
    let raw = tmp.path().join("stripe.raw");
    let red: [u8; 3] = [220, 30, 30];
    let blue: [u8; 3] = [30, 30, 220];
    std::fs::write(&raw, stripe_raw(60, 6, red, blue)).unwrap();
    std::env::set_var(
        "DS_AMBILIGHT_SCREEN_CMD",
        format!("while true; do cat {}; sleep 0.05; done", raw.display()),
    );
    std::env::set_var("DS_AMBILIGHT_SCREEN_GEOM", "60x6");

    let mut pipeline = Pipeline::new(
        ds184_screen_config(port),
        &dir.join("daemon.sock"),
        &dir.join("token"),
    )
    .unwrap();
    wait_map(&pipeline, Duration::from_secs(25), |m| {
        let placed = |k: &str| {
            m.devices
                .values()
                .any(|d| d.kind == k && d.placement.is_some())
        };
        placed("knobs") && placed("dial") && placed("keys")
    });

    // one tick so the placement version bump re-resolves against the dial reseat
    tick_and_drain(&mut pipeline).await;
    let rp = pipeline.resolved_paths();
    assert_eq!(rp[0].as_ref().unwrap().as_slice(), ["/controls/base/led"]);
    assert_eq!(
        rp[1].as_ref().unwrap().as_slice(),
        [
            "/controls/knobs/0/led",
            "/controls/knobs/1/led",
            "/controls/knobs/2/led"
        ]
    );
    assert_eq!(
        rp[2].as_ref().unwrap().as_slice(),
        ["/controls/dial/brightness"]
    );
    assert_eq!(rp[3].as_ref().unwrap().len(), 15);

    // tick until the stripe lands: base = stripe average, knobs = x bands
    let mut base = None;
    let mut knobs = None;
    for _ in 0..15 {
        tick_and_drain(&mut pipeline).await;
        let b = get_value(&mut c, "/controls/base/led").and_then(|v| color_of(&v));
        let k = knobs_rgb(&mut c);
        if let (Some(b), Some(k)) = (b, k) {
            base = Some(b);
            knobs = Some(k);
            // stripe avg of left red / right blue halves
            if close(b, (125, 30, 125), 45)
                && close(k[0], (220, 30, 30), 45)
                && close(k[2], (30, 30, 220), 45)
            {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let base = base.expect("base led written from the screen stripe");
    let knobs = knobs.expect("knob leds written from the screen stripe");
    assert!(
        close(base, (125, 30, 125), 45),
        "base led = stripe average, got {base:?}"
    );
    assert!(
        close(knobs[0], (220, 30, 30), 45) && close(knobs[2], (30, 30, 220), 45),
        "knob bands follow screen x (left red -> knob0, right blue -> knob2), got {knobs:?}"
    );
    let dial_bri = get_value(&mut c, "/controls/dial/brightness")
        .and_then(|v| v.as_u64())
        .expect("dial brightness written");
    assert!((15..=100).contains(&dial_bri), "dial brightness {dial_bri}");
    let keys_bri = get_value(&mut c, "/controls/keys/0/brightness")
        .and_then(|v| v.as_u64())
        .expect("keys brightness written");
    assert!((15..=100).contains(&keys_bri), "keys brightness {keys_bri}");

    // recolour the stripe to solid green; everything must follow without reload
    let green: [u8; 3] = [30, 200, 30];
    std::fs::write(&raw, stripe_raw(60, 6, green, green)).unwrap();
    let mut base = None;
    let mut knobs = None;
    for _ in 0..15 {
        tick_and_drain(&mut pipeline).await;
        let b = get_value(&mut c, "/controls/base/led").and_then(|v| color_of(&v));
        let k = knobs_rgb(&mut c);
        if let (Some(b), Some(k)) = (b, k) {
            base = Some(b);
            knobs = Some(k);
            if close(b, (30, 200, 30), 45) && close(k[0], (30, 200, 30), 45) {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(
        close(base.unwrap(), (30, 200, 30), 45),
        "base led follows the recoloured stripe, got {base:?}"
    );
    assert!(
        close(knobs.unwrap()[0], (30, 200, 30), 45),
        "knob0 follows the recoloured stripe, got {knobs:?}"
    );

    std::env::remove_var("DS_AMBILIGHT_SCREEN_CMD");
    std::env::remove_var("DS_AMBILIGHT_SCREEN_GEOM");
}

/// DS-187: `n_frames` solid-gray 60x6 rgb24 frames with a per-frame global shift
/// cycling base-1, base, base+1 (capture noise on a static screen).
fn noisy_raw(w: u32, h: u32, base: u8, n_frames: usize) -> Vec<u8> {
    let mut v = Vec::new();
    for i in 0..n_frames {
        let g = base as i16 + ((i % 3) as i16 - 1);
        let g = g.clamp(0, 255) as u8;
        for _ in 0..(w * h) {
            v.extend_from_slice(&[g, g, g]);
        }
    }
    v
}

/// DS-187 integration: a static screen with ±1 per-frame capture noise must NOT
/// flicker the backlight. 50 noisy ticks produce zero writes after the first;
/// a real content change produces exactly the one quantized write and then
/// silence again.
#[tokio::test(flavor = "multi_thread")]
async fn ds187_noisy_static_screen_does_not_flicker_backlight() {
    let _serial = SERIAL.lock().await;
    let Some(_bin) = daemon_bin() else {
        eprintln!("skip: target/debug/ds-daemon not built");
        return;
    };
    let stack = Stack::start();
    let dir = stack.dir();
    let port = stack.port();
    let mut c = connect_client(&dir);

    ds_vdev::ctl::request(&stack.vdev_sock, "move keys 1-3-1").unwrap();
    let all_placed = |d: &Value| {
        let o = d.as_object().unwrap();
        let placed = |k: &str| {
            o.values()
                .any(|x| x["kind"] == json!(k) && x["placement"].is_object())
        };
        placed("knobs") && placed("dial") && placed("keys")
    };
    let mut seated = false;
    for slot in ["4-2", "4-4", "3-1", "2-4", "4-1", "1-4", "2-1"] {
        ds_vdev::ctl::request(&stack.vdev_sock, &format!("move dial {slot}")).unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if all_placed(&get_devices(&mut c)) {
                seated = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if seated {
            break;
        }
    }
    assert!(seated, "no dial connector seats keys+knobs+dial together");
    wait_devices(&mut c, Duration::from_secs(8), all_placed);

    // fake screen source: loop a raw file of noisy static frames (gray 100 +-1)
    let tmp = tempfile::tempdir().unwrap();
    let raw = tmp.path().join("stripe.raw");
    std::fs::write(&raw, noisy_raw(60, 6, 100, 12)).unwrap();
    std::env::set_var(
        "DS_AMBILIGHT_SCREEN_CMD",
        format!("while true; do cat {}; sleep 0.02; done", raw.display()),
    );
    std::env::set_var("DS_AMBILIGHT_SCREEN_GEOM", "60x6");

    let mut pipeline = Pipeline::new(
        ds184_screen_config(port),
        &dir.join("daemon.sock"),
        &dir.join("token"),
    )
    .unwrap();
    wait_map(&pipeline, Duration::from_secs(8), |m| {
        let placed = |k: &str| {
            m.devices
                .values()
                .any(|d| d.kind == k && d.placement.is_some())
        };
        placed("knobs") && placed("dial") && placed("keys")
    });

    // warm-up: tick until the dial brightness is written once
    let mut v0 = None;
    for _ in 0..15 {
        tick_and_drain(&mut pipeline).await;
        if let Some(v) = get_value(&mut c, "/controls/dial/brightness").and_then(|v| v.as_u64()) {
            v0 = Some(v);
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let v0 = v0.expect("dial brightness written");
    // gray 100 +-1 -> raw brightness 55..57 -> quantized (step 5) to 55
    assert_eq!(v0, 55, "quantized first write, got {v0}");

    // 50 noisy ticks: zero further writes (writer counters: sets unchanged)
    let w = pipeline.writer();
    let sets0 = w.counters().1;
    for _ in 0..50 {
        tick_and_drain(&mut pipeline).await;
    }
    let sets1 = w.counters().1;
    assert_eq!(
        sets1, sets0,
        "50 noisy ticks must produce zero writes (sets {sets0} -> {sets1})"
    );
    let v1 = get_value(&mut c, "/controls/dial/brightness")
        .and_then(|v| v.as_u64())
        .unwrap();
    assert_eq!(v1, v0, "backlight must not flicker on static noise");
    let k0 = knob_color(&mut c, 0);
    assert!(k0.is_some(), "knob leds written");

    // a real content change: rewrite the stripe to solid gray 170
    std::fs::write(&raw, noisy_raw(60, 6, 170, 12)).unwrap();
    let mut v2 = None;
    for _ in 0..40 {
        tick_and_drain(&mut pipeline).await;
        if let Some(v) = get_value(&mut c, "/controls/dial/brightness").and_then(|v| v.as_u64()) {
            if v != v0 {
                v2 = Some(v);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let v2 = v2.expect("real change must be written");
    // gray 170 -> lum ~0.667 -> bri ~85 -> quantized 85
    assert_eq!(v2, 85, "real change lands quantized, got {v2} (was {v0})");
    let sets2 = w.counters().1;
    assert!(sets2 > sets1, "the real change wrote ({sets1} -> {sets2})");
    // and silence again after it
    for _ in 0..20 {
        tick_and_drain(&mut pipeline).await;
    }
    assert_eq!(
        w.counters().1,
        sets2,
        "no writes after the real change settled (sets {sets2} -> {})",
        w.counters().1
    );
    assert_eq!(
        get_value(&mut c, "/controls/dial/brightness").and_then(|v| v.as_u64()),
        Some(85)
    );

    std::env::remove_var("DS_AMBILIGHT_SCREEN_CMD");
    std::env::remove_var("DS_AMBILIGHT_SCREEN_GEOM");
}

/// DS-189 integration: the screen-source hook starts all-black; after
/// `black_ticks` consecutive black frames the source must tear down and
/// re-probe. Rewriting the hook file to a colour mid-test, the re-probed
/// source picks it up and the base LED leaves black within a few ticks.
#[tokio::test(flavor = "multi_thread")]
async fn ds189_black_stripe_triggers_reprobe_and_recovers() {
    let _serial = SERIAL.lock().await;
    let Some(_bin) = daemon_bin() else {
        eprintln!("skip: target/debug/ds-daemon not built");
        return;
    };
    let stack = Stack::start();
    let dir = stack.dir();
    let port = stack.port();
    let mut c = connect_client(&dir);

    ds_vdev::ctl::request(&stack.vdev_sock, "move keys 1-3-1").unwrap();
    let all_placed = |d: &Value| {
        let o = d.as_object().unwrap();
        let placed = |k: &str| {
            o.values()
                .any(|x| x["kind"] == json!(k) && x["placement"].is_object())
        };
        placed("knobs") && placed("dial") && placed("keys")
    };
    let mut seated = false;
    for slot in ["4-2", "4-4", "3-1", "2-4", "4-1", "1-4", "2-1"] {
        ds_vdev::ctl::request(&stack.vdev_sock, &format!("move dial {slot}")).unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if all_placed(&get_devices(&mut c)) {
                seated = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if seated {
            break;
        }
    }
    assert!(seated);
    wait_devices(&mut c, Duration::from_secs(8), all_placed);

    // hook: loop a raw file that starts BLACK
    let tmp = tempfile::tempdir().unwrap();
    let raw = tmp.path().join("stripe.raw");
    std::fs::write(&raw, noisy_raw(60, 6, 0, 12)).unwrap(); // black frames
    std::env::set_var(
        "DS_AMBILIGHT_SCREEN_CMD",
        format!("while true; do cat {}; sleep 0.02; done", raw.display()),
    );
    std::env::set_var("DS_AMBILIGHT_SCREEN_GEOM", "60x6");

    let mut cfg = ds184_screen_config(port);
    cfg.screen.black_ticks = 3;
    cfg.screen.reprobe_secs = 1;
    cfg.screen.blacklist_secs = 1; // DS-191: blacklisted hook must expire fast for recovery
    let mut pipeline = Pipeline::new(cfg, &dir.join("daemon.sock"), &dir.join("token")).unwrap();
    wait_map(&pipeline, Duration::from_secs(8), |m| {
        let placed = |k: &str| {
            m.devices
                .values()
                .any(|d| d.kind == k && d.placement.is_some())
        };
        placed("knobs") && placed("dial") && placed("keys")
    });

    // tick through the black streak: after 3 black frames the source re-probes
    // (hook respawns, still black) — base led stays black or unwritten
    for _ in 0..6 {
        tick_and_drain(&mut pipeline).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    // now the "session came up": the stripe file becomes coloured
    std::fs::write(&raw, noisy_raw(60, 6, 150, 12)).unwrap();
    let mut got = None;
    for _ in 0..30 {
        tick_and_drain(&mut pipeline).await;
        if let Some(v) = get_value(&mut c, "/controls/base/led") {
            if let Some(col) = color_of(&v) {
                if col.0 > 60 {
                    got = Some(col);
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let got =
        got.expect("base led must leave black after the stripe turns coloured (reprobe recovery)");
    assert!(
        got.0 > 60 && got.1 > 60 && got.2 > 60,
        "recovered colour {got:?}"
    );

    std::env::remove_var("DS_AMBILIGHT_SCREEN_CMD");
    std::env::remove_var("DS_AMBILIGHT_SCREEN_GEOM");
}

/// DS-190: raw frames alternating two nearby grays (103/104 -> raw brightness
/// 57/58, straddling the 55/60 step edge) must produce ZERO backlight writes
/// after the first thanks to hysteresis; a real change then writes once.
fn alternating_raw(w: u32, h: u32, g1: u8, g2: u8, n_frames: usize) -> Vec<u8> {
    let mut v = Vec::new();
    for i in 0..n_frames {
        let g = if i % 2 == 0 { g1 } else { g2 };
        for _ in 0..(w * h) {
            v.extend_from_slice(&[g, g, g]);
        }
    }
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn ds190_boundary_oscillation_writes_nothing_hysteresis_holds() {
    let _serial = SERIAL.lock().await;
    let Some(_bin) = daemon_bin() else {
        eprintln!("skip: target/debug/ds-daemon not built");
        return;
    };
    let stack = Stack::start();
    let dir = stack.dir();
    let port = stack.port();
    let mut c = connect_client(&dir);

    ds_vdev::ctl::request(&stack.vdev_sock, "move keys 1-3-1").unwrap();
    let all_placed = |d: &Value| {
        let o = d.as_object().unwrap();
        let placed = |k: &str| {
            o.values()
                .any(|x| x["kind"] == json!(k) && x["placement"].is_object())
        };
        placed("knobs") && placed("dial") && placed("keys")
    };
    let mut seated = false;
    for slot in ["4-2", "4-4", "3-1", "2-4", "4-1", "1-4", "2-1"] {
        ds_vdev::ctl::request(&stack.vdev_sock, &format!("move dial {slot}")).unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if all_placed(&get_devices(&mut c)) {
                seated = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if seated {
            break;
        }
    }
    assert!(seated);
    wait_devices(&mut c, Duration::from_secs(8), all_placed);

    // hook: frames alternating gray 103/104 (raw brightness 57/58, boundary 55/60)
    let tmp = tempfile::tempdir().unwrap();
    let raw = tmp.path().join("stripe.raw");
    std::fs::write(&raw, alternating_raw(60, 6, 103, 104, 12)).unwrap();
    std::env::set_var(
        "DS_AMBILIGHT_SCREEN_CMD",
        format!("while true; do cat {}; sleep 0.02; done", raw.display()),
    );
    std::env::set_var("DS_AMBILIGHT_SCREEN_GEOM", "60x6");

    let mut pipeline = Pipeline::new(
        ds184_screen_config(port),
        &dir.join("daemon.sock"),
        &dir.join("token"),
    )
    .unwrap();
    wait_map(&pipeline, Duration::from_secs(8), |m| {
        let placed = |k: &str| {
            m.devices
                .values()
                .any(|d| d.kind == k && d.placement.is_some())
        };
        placed("knobs") && placed("dial") && placed("keys")
    });

    // first write lands (raw ~57/58 -> quantized 55)
    let mut v0 = None;
    for _ in 0..15 {
        tick_and_drain(&mut pipeline).await;
        if let Some(v) = get_value(&mut c, "/controls/dial/brightness").and_then(|v| v.as_u64()) {
            v0 = Some(v);
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert_eq!(v0, Some(55), "first write quantized to 55, got {v0:?}");

    // 50 oscillating ticks: zero writes (hysteresis holds the bucket)
    let w = pipeline.writer();
    let sets0 = w.counters().1;
    for _ in 0..50 {
        tick_and_drain(&mut pipeline).await;
    }
    assert_eq!(
        w.counters().1,
        sets0,
        "boundary oscillation must produce zero writes (sets {sets0} -> {})",
        w.counters().1
    );
    assert_eq!(
        get_value(&mut c, "/controls/dial/brightness").and_then(|v| v.as_u64()),
        Some(55)
    );

    // a real change (solid gray 170 -> raw 85 -> quantized 85) writes once
    std::fs::write(&raw, noisy_raw(60, 6, 170, 12)).unwrap();
    let mut v2 = None;
    for _ in 0..40 {
        tick_and_drain(&mut pipeline).await;
        if let Some(v) = get_value(&mut c, "/controls/dial/brightness").and_then(|v| v.as_u64()) {
            if v != 55 {
                v2 = Some(v);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert_eq!(
        v2,
        Some(85),
        "real change lands once, quantized, got {v2:?}"
    );
    let sets2 = w.counters().1;
    assert!(sets2 > sets0);
    for _ in 0..20 {
        tick_and_drain(&mut pipeline).await;
    }
    assert_eq!(w.counters().1, sets2, "silence after the real change");

    std::env::remove_var("DS_AMBILIGHT_SCREEN_CMD");
    std::env::remove_var("DS_AMBILIGHT_SCREEN_GEOM");
}
