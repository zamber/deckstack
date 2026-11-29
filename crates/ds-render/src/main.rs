//! `ds-render` — the DS-153 renderer peer process.
//!
//! Usage:
//!   ds-render [--socket PATH] [--stream-sock PATH] [--token PATH] [--config PATH]
//!             [--once] [--duration SECS] [--bench [ITERS]] [--dump-config] [--version]
//!
//! Defaults: socket = the daemon's default control socket, stream socket / token next
//! to it, config = `render.json` next to them. With no `--once`/`--bench` it runs until
//! SIGTERM, pushing frames on content change (or at `fps` when configured), reconnecting
//! to the daemon with a backoff loop when the connection drops (DS-161) and hot-reloading
//! `render.json` when it changes on disk.

use ds_render::{bench, render::RenderConfig, Renderer};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

struct Args {
    socket: Option<PathBuf>,
    stream_sock: Option<PathBuf>,
    token: Option<PathBuf>,
    config: Option<PathBuf>,
    once: bool,
    duration: Option<u64>,
    bench: Option<u32>,
    dump_config: bool,
    version: bool,
    help: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        socket: None,
        stream_sock: None,
        token: None,
        config: None,
        once: false,
        duration: None,
        bench: None,
        dump_config: false,
        version: false,
        help: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--socket" => a.socket = Some(PathBuf::from(expect_val(&mut it, "--socket")?)),
            "--stream-sock" => {
                a.stream_sock = Some(PathBuf::from(expect_val(&mut it, "--stream-sock")?))
            }
            "--token" => a.token = Some(PathBuf::from(expect_val(&mut it, "--token")?)),
            "--config" => a.config = Some(PathBuf::from(expect_val(&mut it, "--config")?)),
            "--once" => a.once = true,
            "--duration" => {
                let v = expect_val(&mut it, "--duration")?;
                a.duration = Some(v.parse().map_err(|_| format!("bad --duration {v}"))?);
            }
            "--bench" => {
                // optional iters value (only when the next arg is a number)
                let next = it.next();
                a.bench = Some(match next.as_deref() {
                    Some(v) if v.chars().all(|c| c.is_ascii_digit()) && !v.is_empty() => {
                        v.parse().map_err(|_| format!("bad --bench {v:?}"))?
                    }
                    Some(other) => {
                        // not a number: it was another flag — we cannot push back, so only
                        // accept known flag names here
                        return Err(format!("unexpected argument after --bench: {other}"));
                    }
                    None => 200,
                });
            }
            "--dump-config" => a.dump_config = true,
            "--version" => a.version = true,
            "-h" | "--help" => a.help = true,
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(a)
}

fn expect_val(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    it.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn help() -> &'static str {
    "ds-render — DS-153 renderer peer process (content state -> GPU/CPU canvas -> DSF1 frames)

USAGE:
  ds-render [OPTIONS]

OPTIONS:
  --socket PATH        daemon control socket (default: ds-ipc default path)
  --stream-sock PATH   daemon stream socket (default: stream.sock next to the socket)
  --token PATH         token file (default: token next to the socket)
  --config PATH        render.json config (default: render.json next to the socket)
  --once               render+push one frame and exit
  --duration SECS      run for SECS seconds then exit
  --bench [ITERS]      print the perf table (init/compile/per-frame ms) and exit
  --dump-config        print the effective config as JSON and exit
  --version            print version
  -h, --help           this help

ENV:
  DS_RENDER_NO_GPU=1   force the CPU canvas (hubdeck HUBDECK_NO_GPU pattern)
"
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("ds-render: {e}\n\n{}", help());
            return ExitCode::from(2);
        }
    };
    if args.help {
        print!("{}", help());
        return ExitCode::SUCCESS;
    }
    if args.version {
        println!("{} {}", ds_render::CRATE_NAME, ds_render::version());
        return ExitCode::SUCCESS;
    }
    if let Some(iters) = args.bench {
        bench::run(iters);
        return ExitCode::SUCCESS;
    }

    // effective config: file (if any) overridden by CLI flags
    let config_path = args.config.clone().unwrap_or_else(|| {
        ds_ipc::paths::default_socket_path()
            .parent()
            .map(|d| d.join("render.json"))
            .unwrap_or_else(|| PathBuf::from("render.json"))
    });
    let mut cfg = match RenderConfig::load(&config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ds-render: {e}");
            return ExitCode::from(2);
        }
    };
    if args.socket.is_some() {
        cfg.socket = args.socket;
    }
    if args.stream_sock.is_some() {
        cfg.stream_sock = args.stream_sock;
    }
    if args.token.is_some() {
        cfg.token = args.token;
    }

    if args.dump_config {
        println!("{}", serde_json::to_string_pretty(&cfg).unwrap());
        return ExitCode::SUCCESS;
    }

    if args.once {
        // one-shot mode fails fast (tests, cron-style runs)
        let mut renderer = match Renderer::connect(&cfg) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("ds-render: {e}");
                return ExitCode::FAILURE;
            }
        };
        log_connected(&cfg, &renderer);
        if let Err(e) = renderer.tick(true) {
            eprintln!("ds-render: {e}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    // service mode: retry the connect/run loop forever with backoff (DS-161) — the
    // daemon may not be up yet when a systemd unit starts before deckstack.service
    let mut backoff = ds_render::render::RECONNECT_MIN;
    loop {
        match Renderer::connect(&cfg) {
            Ok(mut renderer) => {
                log_connected(&cfg, &renderer);
                backoff = ds_render::render::RECONNECT_MIN;
                match renderer.run(args.duration.map(Duration::from_secs)) {
                    Ok(()) => return ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("ds-render: run ended: {e}; retrying in {backoff:?}");
                    }
                }
            }
            Err(e) => {
                eprintln!("ds-render: connect failed: {e}; retrying in {backoff:?}");
            }
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(ds_render::render::RECONNECT_MAX);
    }
}

fn log_connected(cfg: &ds_render::render::RenderConfig, renderer: &Renderer) {
    eprintln!(
        "[ds-render] v{} connected to {} (gpu: {})",
        ds_render::version(),
        cfg.socket_path().display(),
        renderer
            .gpu_info
            .clone()
            .unwrap_or_else(|| "off (CPU canvas + CPU layers)".into())
    );
}
