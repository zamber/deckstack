//! `ds-ambilight` binary — the DS-151 ambilight/backlight helper process.
//!
//! Usage:
//!   ds-ambilight [--socket PATH] [--preview-port N] [--token-file PATH]
//!                [--config PATH] [--once] [--duration SECS] [--dump-config] [--resolve]
//!
//! Defaults: socket = the daemon socket next to the data dir
//! (`$XDG_RUNTIME_DIR/deckstack/daemon.sock`), preview port = `<data-dir>/http.port`,
//! token file = `<data-dir>/token`, config = `<data-dir>/ambilight.json` (defaults
//! when absent). `--once` runs a single tick + drain (used by tests); `--duration`
//! bounds the run. It talks ONLY to the daemon socket + the read-only preview WS;
//! never HID.

use ds_ambilight::log;
use ds_ambilight::{config::Config, Pipeline};
use ds_ambilight::{log_info, log_warn};
use ds_ambilight::{ConfigWatch, SourceKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn usage() -> String {
    format!(
        "ds-ambilight {} — ambilight/backlight helper (DS-151): screen frames/camera -> LED state via the daemon socket (no HID)\n\
         USAGE:\n  ds-ambilight [--socket PATH] [--preview-port N] [--token-file PATH] [--config PATH] [--once] [--duration SECS] [--dump-config]\n\
         DEFAULTS: socket $XDG_RUNTIME_DIR/deckstack/daemon.sock, port <data-dir>/http.port, token <data-dir>/token, config <data-dir>/ambilight.json",
        ds_ambilight::version()
    )
}

struct Args {
    socket: PathBuf,
    token_file: PathBuf,
    config: PathBuf,
    preview_port: Option<u16>,
    once: bool,
    duration: Option<f64>,
    dump_config: bool,
    resolve: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut socket: Option<PathBuf> = None;
    let mut token_file: Option<PathBuf> = None;
    let mut config: Option<PathBuf> = None;
    let mut preview_port: Option<u16> = None;
    let mut once = false;
    let mut duration = None;
    let mut dump_config = false;
    let mut resolve = false;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut take = |name: &str| -> Result<String, String> {
            it.next().ok_or_else(|| format!("{name} needs a value"))
        };
        match a.as_str() {
            "--socket" => socket = Some(PathBuf::from(take("--socket")?)),
            "--token-file" => token_file = Some(PathBuf::from(take("--token-file")?)),
            "--config" => config = Some(PathBuf::from(take("--config")?)),
            "--preview-port" => {
                preview_port = Some(take("--preview-port")?.parse().map_err(|_| "bad port")?)
            }
            "--once" => once = true,
            "--duration" => {
                duration = Some(take("--duration")?.parse().map_err(|_| "bad seconds")?)
            }
            "--dump-config" => dump_config = true,
            "--resolve" => resolve = true,
            "-h" | "--help" => return Err(usage()),
            other => return Err(format!("unknown argument {other:?}\n{}", usage())),
        }
    }
    let socket = socket.unwrap_or_else(ds_ipc::paths::default_socket_path);
    let dir = socket
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    Ok(Args {
        token_file: token_file.unwrap_or_else(|| dir.join("token")),
        config: config.unwrap_or_else(|| dir.join("ambilight.json")),
        socket,
        preview_port,
        once,
        duration,
        dump_config,
        resolve,
    })
}

/// The preview port from `<data-dir>/http.port` (the surface publishes it there).
fn port_from_data_dir(dir: &Path) -> Option<u16> {
    std::fs::read_to_string(dir.join("http.port"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    // DS-165: level from RUST_LOG (default info) before any log macro fires
    log::init_from_env();
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let mut cfg = match Config::load(&args.config) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ds-ambilight: {e}");
            std::process::exit(1);
        }
    };
    if args.dump_config {
        println!("{}", serde_json::to_string_pretty(&cfg).unwrap());
        return;
    }
    if args.resolve {
        // DS-159: resolve every selector against the live placement once and print
        let pc = match ds_ambilight::PlacementClient::start(&args.socket, &args.token_file) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("ds-ambilight: {e}");
                std::process::exit(6);
            }
        };
        let (_, map) = pc.current();
        let out: Vec<serde_json::Value> = cfg
            .assignments
            .iter()
            .enumerate()
            .map(|(i, r)| match &r.selector {
                Some(sel) => match ds_ambilight::selector::resolve(sel, &map) {
                    Ok(ts) => serde_json::json!({
                        "assignment": i, "selector": sel, "resolved": true,
                        "targets": ts.iter().map(|t| serde_json::json!({
                            "serial": t.serial, "kind": t.kind.name(), "index": t.index,
                            "path": t.path, "cell": [t.cell.0, t.cell.1],
                        })).collect::<Vec<_>>(),
                    }),
                    Err(e) => serde_json::json!({"assignment": i, "selector": sel, "resolved": false, "error": e}),
                },
                None => serde_json::json!({"assignment": i, "controls": r.controls, "resolved": true}),
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
        return;
    }
    // DS-179: an explicit --preview-port (or config preview_port) is static;
    // otherwise the pipeline resolves <socket-dir>/http.port at startup AND
    // re-reads it on every WS reconnect (the daemon republishes it on restart
    // with a new port), so a daemon restart cannot strand the helper.
    if let Some(p) = args.preview_port {
        cfg.preview_port = Some(p);
    }
    if cfg.source == SourceKind::ScreenFrames && cfg.preview_port.is_none() {
        let dir = args.socket.parent().unwrap_or(Path::new("."));
        if port_from_data_dir(dir).is_none() {
            log_warn!("ds-antilight: no preview port yet (--preview-port or <data-dir>/http.port); will keep re-reading the port file on reconnect; the /preview surface must run (ds-daemon run --preview)");
        }
    }
    let mut pipeline = match Pipeline::new(cfg.clone(), &args.socket, &args.token_file) {
        Ok(p) => p,
        Err(e) => {
            log_warn!("ds-ambilight: {e}");
            std::process::exit(6);
        }
    };
    let writer = pipeline.writer();
    // DS-183: the writer's control socket auto-reconnects after a daemon restart
    // (close + connect + hello + auth + resubscribe, retry the failed op once, then
    // back off 2 s..30 s; one warn per outage; 30 s watchdog on the last ok round-trip).
    writer.set_reconnect_ctx(args.socket.clone(), args.token_file.clone());
    let drain = tokio::spawn(writer.clone().run_drain_loop(cfg.writer_hz));
    log_info!(
        "ds-ambilight {} starting: source={:?} poll={}Hz writer={}Hz targets={:?} write_cap={}/s",
        ds_ambilight::version(),
        cfg.source,
        cfg.poll_hz,
        cfg.writer_hz,
        cfg.targets,
        cfg.max_writes_per_sec
    );
    if args.once {
        match pipeline.tick_once().await {
            Ok(plan) => log_info!(
                "ds-ambilight: tick ok, {} led offer(s)",
                plan.leds.len() + plan.backlights.len()
            ),
            Err(e) => log_warn!("ds-ambilight: tick error: {e}"),
        }
        // give the drain task a moment, then drain synchronously once more
        tokio::time::sleep(Duration::from_millis(150)).await;
        let w = pipeline.writer();
        let n = tokio::task::spawn_blocking(move || w.drain_once())
            .await
            .unwrap_or_else(|_| Err("drain panicked".to_string()));
        match &n {
            Ok(k) => log_info!("ds-ambilight: drained {k} set op(s)"),
            Err(e) => log_warn!("ds-ambilight: drain error: {e}"),
        }
        drain.abort();
        return;
    }
    // DS-165: watch the config file — reload only on a real content change, at most
    // once per watch.min_interval_ms (identical rewrites are a content-hash no-op)
    let watch = if cfg.watch.enabled {
        Some(ConfigWatch::new(args.config.clone(), &cfg.watch))
    } else {
        None
    };
    let run = pipeline.run(watch, args.duration.map(Duration::from_secs_f64));
    let _ = run.await;
    drain.abort();
}
