//! Integration test against the running vdev demo daemon (DS-151):
//!
//!   socket  /tmp/ds121-demo/daemon.sock   (env DS_AMBILIGHT_TEST_SOCKET)
//!   port    <socket dir>/http.port        (39955 for the demo)
//!   token   <socket dir>/token
//!
//! Skips (passes trivially) when the daemon is not reachable, so `cargo test
//! --workspace` stays green in CI without a vdev.
//!
//! What it does: push a synthetic PNG frame to the vdev over the stream socket,
//! run one ambilight pipeline tick (screen-frames source via /preview/ws), drain the
//! writer, and assert the LED/backlight state paths changed to match the frame —
//! then push a different frame and assert the change again. LED values present
//! before the test are restored at the end.

use ds_ambilight::{Brightness, Config, Pipeline, Region, RegionMode, SourceKind};
use ds_ipc::frames::limits::MAX_PAYLOAD_BYTES;
use ds_ipc::frames::{Frame, FrameFormat, FrameMeta, DSCTL_MAGIC};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn vdev_dir() -> Option<PathBuf> {
    let sock = std::env::var("DS_AMBILIGHT_TEST_SOCKET")
        .unwrap_or_else(|_| "/tmp/ds121-demo/daemon.sock".to_string());
    let sock = PathBuf::from(sock);
    if !sock.exists() {
        return None;
    }
    let dir = sock.parent().unwrap().to_path_buf();
    if !dir.join("http.port").exists() || !dir.join("token").exists() {
        return None;
    }
    Some(dir)
}

fn connect_client(dir: &Path) -> Option<ds_client::Client> {
    let mut c = ds_client::Client::connect(&dir.join("daemon.sock")).ok()?;
    c.hello("ds-ambilight-test").ok()?;
    c.authenticate_token_file(Some(&dir.join("token"))).ok()?;
    Some(c)
}

fn preview_port(dir: &Path) -> u16 {
    std::fs::read_to_string(dir.join("http.port"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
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
    // wait for the stream-credit grant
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
    ds_ipc::frames::write_frame(&mut s, &frame).map_err(|e| e.message)?;
    // wait for stream-ack of this seq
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

fn get_value(c: &mut ds_client::Client, path: &str) -> Option<Value> {
    // the get reply nests the value under "result" (docs/contracts/ipc.md)
    c.get(path, None)
        .ok()
        .and_then(|r| r.get("result").and_then(|res| res.get("value")).cloned())
}

fn set_value(c: &mut ds_client::Client, path: &str, value: Value) {
    c.set(json!([{"op": "set", "path": path, "value": value}]), None)
        .unwrap();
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

fn test_config(port: u16) -> Config {
    let cfg = Config {
        source: SourceKind::ScreenFrames,
        preview_port: Some(port),
        poll_hz: 10.0,
        targets: vec!["keys".into()],
        regions: vec![
            Region {
                frame: "keys".into(),
                rect: [0.0, 0.0, 1.0, 1.0],
                mode: RegionMode::Dominant,
                columns: 1,
                brightness: Brightness::Luminance,
                controls: vec!["/controls/base/led".into()],
            },
            Region {
                frame: "keys".into(),
                rect: [0.0, 0.0, 1.0, 1.0],
                mode: RegionMode::Band,
                columns: 2,
                brightness: Brightness::Peak,
                controls: vec![
                    "/controls/knobs/0/led".into(),
                    "/controls/knobs/1/led".into(),
                ],
            },
        ],
        smoothing_alpha: 0.35,
        jump_threshold: 60,
        change_threshold: 8,
        min_led_brightness: 4,
        min_screen_brightness: 18,
        screen_backlight_paths: vec![
            "/controls/keys/0/brightness".into(),
            "/controls/dial/brightness".into(),
        ],
        writer_hz: 20.0,
        max_sets_per_frame: 8,
        camera: Default::default(),
    };
    cfg.validate().unwrap();
    cfg
}

#[tokio::test(flavor = "multi_thread")]
async fn ambilight_drives_led_state_from_vdev_frames() {
    let Some(dir) = vdev_dir() else {
        eprintln!("skip: no vdev demo daemon at /tmp/ds121-demo (set DS_AMBILIGHT_TEST_SOCKET)");
        return;
    };
    let Some(mut probe) = connect_client(&dir) else {
        eprintln!("skip: vdev daemon not reachable");
        return;
    };
    let port = preview_port(&dir);
    // save + restore the LED/backlight values we touch
    let paths = [
        "/controls/base/led",
        "/controls/knobs/0/led",
        "/controls/knobs/1/led",
        "/controls/keys/0/brightness",
        "/controls/dial/brightness",
    ];
    let saved: Vec<Option<Value>> = paths.iter().map(|p| get_value(&mut probe, p)).collect();

    let result = run(&dir, port).await;

    // restore
    for (p, v) in paths.iter().zip(saved.iter()) {
        if let Some(v) = v {
            set_value(&mut probe, p, v.clone());
        }
    }
    result.unwrap();
}

async fn run(dir: &Path, port: u16) -> Result<(), String> {
    // 1) push a solid warm frame (left=right=warm red) to the vdev panel
    let warm: [u8; 3] = [200, 60, 40];
    let png = solid_png(480, 272, warm, warm);
    push_stream_frame(dir, "keys", &png, 480, 272, 9001)?;

    let cfg = test_config(port);
    let mut pipeline = Pipeline::new(cfg, &dir.join("daemon.sock"), &dir.join("token"))?;
    let plan = pipeline.tick_once().await?;
    if plan.leds.len() != 3 {
        return Err(format!(
            "expected 3 led offers (base + 2 bands), got {:?}",
            plan.leds
        ));
    }
    let w = pipeline.writer();
    let n = tokio::task::spawn_blocking(move || w.drain_once())
        .await
        .map_err(|e| e.to_string())??;
    if n < 3 {
        return Err(format!("expected >= 3 set ops, got {n}"));
    }

    // 2) assert the state paths now carry the frame colour
    let mut c = connect_client(dir).ok_or("reconnect failed")?;
    let base = get_value(&mut c, "/controls/base/led").ok_or("no base/led")?;
    let base_rgb = color_of(&base).ok_or("base/led has no color")?;
    if !close(base_rgb, (warm[0], warm[1], warm[2]), 24) {
        return Err(format!(
            "base led {base_rgb:?} should match the warm frame {warm:?} (value {base})"
        ));
    }
    let bri = base["brightness"].as_u64().ok_or("no brightness")?;
    if !(15..=100).contains(&bri) {
        return Err(format!("brightness {bri} out of 15..100"));
    }
    for p in ["/controls/knobs/0/led", "/controls/knobs/1/led"] {
        let v = get_value(&mut c, p).ok_or_else(|| format!("no {p}"))?;
        let rgb = color_of(&v).ok_or("no color")?;
        if !close(rgb, (warm[0], warm[1], warm[2]), 24) {
            return Err(format!("{p} {rgb:?} vs warm {warm:?}"));
        }
    }
    let kbl = get_value(&mut c, "/controls/keys/0/brightness").ok_or("no keys backlight")?;
    if !kbl.as_u64().is_some_and(|v| (15..=100).contains(&v)) {
        return Err(format!("keys brightness {kbl} out of range"));
    }

    // 3) push a split frame (left red / right blue) and tick again: the band must split.
    // The daemon records last_frame when the writer has SENT it to the device, so
    // retry briefly until the new frame is visible.
    let png2 = solid_png(480, 272, [220, 30, 30], [30, 30, 220]);
    push_stream_frame(dir, "keys", &png2, 480, 272, 9002)?;
    let mut last_err = String::new();
    for attempt in 0..10 {
        let cfg2 = test_config(port);
        let mut pipeline2 = Pipeline::new(cfg2, &dir.join("daemon.sock"), &dir.join("token"))?;
        pipeline2.tick_once().await?;
        let w2 = pipeline2.writer();
        tokio::task::spawn_blocking(move || w2.drain_once())
            .await
            .map_err(|e| e.to_string())??;
        let mut c2 = connect_client(dir).ok_or("reconnect failed")?;
        let k0 = color_of(&get_value(&mut c2, "/controls/knobs/0/led").ok_or("no knob0")?)
            .ok_or("no color")?;
        let k1 = color_of(&get_value(&mut c2, "/controls/knobs/1/led").ok_or("no knob1")?)
            .ok_or("no color")?;
        if k0.0 > 150 && k0.2 < 90 && k1.2 > 150 && k1.0 < 90 {
            return Ok(());
        }
        last_err = format!("attempt {attempt}: left {k0:?} right {k1:?}");
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    Err(format!("band did not split after retries: {last_err}"))
}
