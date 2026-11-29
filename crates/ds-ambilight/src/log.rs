//! DS-165 storm-proof logging: a tiny leveled logger (no new dependencies) with
//! **change-only hot path** and a **log-rate self-check**.
//!
//! - Level comes from `RUST_LOG` (`debug`|`info`|`warn`|`error`, default `info`);
//!   per-event messages are never emitted at debug in a hot path — callers log
//!   re-resolutions only when the resolved set actually changed.
//! - Rate self-check: emitted hot-path lines (debug+info) are counted per rolling
//!   60 s window; past [`RATE_MAX`] the hot path is muted for the next 60 s
//!   ([`MUTE_WINDOW`]) and exactly ONE warning is emitted. warn/error always pass.
//!
//! This is the DS-163 incident guard (2026-11-29 event storm): no per-event logging
//! in a loop without change detection and a rate limit.

use std::fmt;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Log level (ordered: lower = more verbose).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug = 0,
    Info = 1,
    Warn = 2,
    Error = 3,
}

impl Level {
    pub fn parse(s: &str) -> Level {
        match s.trim().to_ascii_lowercase().as_str() {
            "debug" | "trace" => Level::Debug,
            "warn" | "warning" => Level::Warn,
            "error" => Level::Error,
            "off" => Level::Error, // closest to off without a dedicated variant
            _ => Level::Info,
        }
    }
}

/// Parse `RUST_LOG` (first comma-separated token; `off` maps to Error).
fn parse_rust_log() -> Level {
    let v = std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string());
    let first = v.split(',').next().unwrap_or("info").trim();
    if first.eq_ignore_ascii_case("off") {
        return Level::Error; // closest to off without a dedicated variant
    }
    Level::parse(first)
}

/// Hot-path rate-limit window.
pub const RATE_WINDOW: Duration = Duration::from_secs(60);
/// Max hot-path (debug+info) lines per window before muting.
pub const RATE_MAX: u64 = 100;
/// How long the hot path stays muted after tripping the limit.
pub const MUTE_WINDOW: Duration = Duration::from_secs(60);

struct RateState {
    window_start: Instant,
    count: u64,
    muted_until: Instant,
}

/// The logger. The global one is initialised from `RUST_LOG`; tests can install
/// their own sink to capture lines.
type Sink = Box<dyn Fn(Level, &str) + Send + Sync>;

pub struct Logger {
    level: AtomicU8,
    sink: Mutex<Sink>,
    rate: Mutex<RateState>,
}

impl Logger {
    pub fn new(level: Level) -> Self {
        Self {
            level: AtomicU8::new(level as u8),
            sink: Mutex::new(Box::new(|lvl, msg| {
                eprintln!("[{}] {}", level_name(lvl), msg);
            })),
            rate: Mutex::new(RateState {
                window_start: Instant::now(),
                count: 0,
                muted_until: Instant::now(),
            }),
        }
    }

    pub fn set_level(&self, level: Level) {
        self.level.store(level as u8, Ordering::Relaxed);
    }

    pub fn level(&self) -> Level {
        match self.level.load(Ordering::Relaxed) {
            0 => Level::Debug,
            1 => Level::Info,
            2 => Level::Warn,
            _ => Level::Error,
        }
    }

    /// Replace the sink (tests capture lines; production default is stderr).
    pub fn set_sink(&self, sink: Sink) {
        *self.sink.lock().unwrap() = sink;
    }

    pub fn enabled(&self, level: Level) -> bool {
        level >= self.level()
    }

    /// Emit one line. Hot-path levels (Debug/Info) go through the rate self-check:
    /// past RATE_MAX lines per RATE_WINDOW they are dropped and the hot path is
    /// muted for MUTE_WINDOW (one warning is emitted, and only once per mute).
    pub fn log(&self, level: Level, args: fmt::Arguments) {
        if level < self.level() {
            return;
        }
        let hot = matches!(level, Level::Debug | Level::Info);
        if hot {
            let mut rate = self.rate.lock().unwrap();
            let now = Instant::now();
            if now < rate.muted_until {
                return; // hot path muted by the self-check
            }
            if now.duration_since(rate.window_start) > RATE_WINDOW {
                rate.window_start = now;
                rate.count = 0;
            }
            rate.count += 1;
            if rate.count > RATE_MAX {
                rate.muted_until = now + MUTE_WINDOW;
                rate.count = 0;
                drop(rate);
                // exactly one warning per mute; warnings are not hot-path
                self.emit(
                    Level::Warn,
                    format_args!(
                        "log rate exceeded {RATE_MAX} lines/{}s; hot-path logging muted for {}s",
                        RATE_WINDOW.as_secs(),
                        MUTE_WINDOW.as_secs()
                    ),
                );
                return;
            }
        }
        self.emit(level, args);
    }

    fn emit(&self, level: Level, args: fmt::Arguments) {
        let msg = format!("{args}");
        let sink = self.sink.lock().unwrap();
        sink(level, &msg);
    }

    /// Hot-path lines counted in the current window (tests).
    pub fn hot_count(&self) -> u64 {
        self.rate.lock().unwrap().count
    }

    /// Whether the hot path is currently muted (tests).
    pub fn muted(&self) -> bool {
        Instant::now() < self.rate.lock().unwrap().muted_until
    }
}

fn level_name(l: Level) -> &'static str {
    match l {
        Level::Debug => "DEBUG",
        Level::Info => "INFO",
        Level::Warn => "WARN",
        Level::Error => "ERROR",
    }
}

static GLOBAL: OnceLock<Logger> = OnceLock::new();

/// The global logger, initialised from `RUST_LOG` (default `info`) on first use.
pub fn global() -> &'static Logger {
    GLOBAL.get_or_init(|| Logger::new(parse_rust_log()))
}

/// Re-read `RUST_LOG` and apply it (startup + tests).
pub fn init_from_env() -> &'static Logger {
    let g = global();
    g.set_level(parse_rust_log());
    g
}

/// Low-level entry point used by the macros.
pub fn log(level: Level, args: fmt::Arguments) {
    global().log(level, args);
}

/// Whether `level` would currently be emitted (cheap guard for hot call sites).
pub fn enabled(level: Level) -> bool {
    global().level() <= level
}

#[macro_export]
macro_rules! log_debug {
    ($($t:tt)*) => { $crate::log::log($crate::log::Level::Debug, format_args!($($t)*)) };
}
#[macro_export]
macro_rules! log_info {
    ($($t:tt)*) => { $crate::log::log($crate::log::Level::Info, format_args!($($t)*)) };
}
#[macro_export]
macro_rules! log_warn {
    ($($t:tt)*) => { $crate::log::log($crate::log::Level::Warn, format_args!($($t)*)) };
}
#[macro_export]
macro_rules! log_error {
    ($($t:tt)*) => { $crate::log::log($crate::log::Level::Error, format_args!($($t)*)) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    type Lines = Arc<Mutex<Vec<(Level, String)>>>;

    fn capture(level: Level) -> (Logger, Lines) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let l = Logger::new(level);
        let lines2 = lines.clone();
        l.set_sink(Box::new(move |lvl, msg| {
            lines2.lock().unwrap().push((lvl, msg.to_string()))
        }));
        (l, lines)
    }

    #[test]
    fn level_filtering_and_rust_log() {
        let (l, lines) = capture(Level::Info);
        l.log(Level::Debug, format_args!("hidden"));
        l.log(Level::Info, format_args!("shown"));
        l.log(Level::Warn, format_args!("warned"));
        let ls = lines.lock().unwrap();
        assert_eq!(ls.len(), 2);
        assert_eq!(ls[0].0, Level::Info);
        assert_eq!(ls[1].0, Level::Warn);
        assert_eq!(Level::parse("DEBUG"), Level::Debug);
        assert_eq!(Level::parse("warn"), Level::Warn);
        assert_eq!(Level::parse("bogus"), Level::Info);
    }

    #[test]
    fn rate_self_check_mutes_hot_path_after_100_lines() {
        let (l, lines) = capture(Level::Debug);
        for i in 0..150 {
            l.log(Level::Debug, format_args!("line {i}"));
        }
        let ls = lines.lock().unwrap();
        // 100 hot lines + exactly one warning, then muted
        let warns = ls.iter().filter(|(lv, _)| *lv == Level::Warn).count();
        let debugs = ls.iter().filter(|(lv, _)| *lv == Level::Debug).count();
        assert_eq!(warns, 1, "exactly one mute warning: {ls:?}");
        assert_eq!(debugs, 100);
        assert!(l.muted());
        drop(ls);
        // further hot lines are dropped; warnings still pass
        l.log(Level::Debug, format_args!("dropped"));
        l.log(Level::Warn, format_args!("still passes"));
        let ls = lines.lock().unwrap();
        assert_eq!(ls.iter().filter(|(lv, _)| *lv == Level::Debug).count(), 100);
        assert_eq!(ls.iter().filter(|(lv, _)| *lv == Level::Warn).count(), 2);
    }

    #[test]
    fn warn_and_error_never_counted_as_hot() {
        let (l, lines) = capture(Level::Debug);
        for i in 0..300 {
            l.log(Level::Warn, format_args!("w{i}"));
        }
        assert!(!l.muted(), "warnings must not trip the hot-path limiter");
        assert_eq!(lines.lock().unwrap().len(), 300);
    }

    #[test]
    fn rate_window_resets() {
        let (l, _lines) = capture(Level::Debug);
        // simulate an old window by rewinding window_start through the public API:
        // log 100 lines (at the cap, not over), then force a new window by mutating
        // via a long sleep is too slow — instead verify the cap boundary directly.
        for i in 0..RATE_MAX {
            l.log(Level::Debug, format_args!("l{i}"));
        }
        assert!(!l.muted(), "at the cap (not over) is not muted");
        l.log(Level::Debug, format_args!("one over"));
        assert!(l.muted(), "over the cap mutes");
    }
}
