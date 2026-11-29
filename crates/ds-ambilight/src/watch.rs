//! DS-165 config watch: poll `ambilight.json`, reload only on a real content change.
//!
//! - **Content-hash no-op skip**: identical bytes (an atomic temp+rename rewrite that
//!   lands the same content) never trigger a reload.
//! - **Min-interval between actual reloads** (default 500 ms): a changed file inside
//!   the interval is deferred to the next poll, and each distinct content is reloaded
//!   at most once.
//!
//! DS-163 hard rule: never reload/write in a loop without change detection + a
//! min-interval.

use crate::config::Config;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Watch knobs (config `watch`, all optional — defaults shown).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct WatchCfg {
    /// Poll the file at all (default true).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Poll interval (default 250 ms).
    #[serde(default = "default_poll_ms")]
    pub poll_ms: u64,
    /// Min interval between actual reloads (default 500 ms).
    #[serde(default = "default_min_interval_ms")]
    pub min_interval_ms: u64,
}

fn default_true() -> bool {
    true
}
fn default_poll_ms() -> u64 {
    250
}
fn default_min_interval_ms() -> u64 {
    500
}

impl Default for WatchCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            poll_ms: default_poll_ms(),
            min_interval_ms: default_min_interval_ms(),
        }
    }
}

fn hash_bytes(b: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    b.hash(&mut h);
    h.finish()
}

/// One watched config file.
pub struct ConfigWatch {
    path: PathBuf,
    poll_every: Duration,
    min_interval: Duration,
    last_poll: Instant,
    /// Hash of the last content we acted on (loaded or rejected).
    last_hash: Option<u64>,
    last_reload: Instant,
    /// Hash seen but deferred by the min-interval (retried on later polls).
    pending_hash: Option<u64>,
}

impl ConfigWatch {
    pub fn new(path: PathBuf, cfg: &WatchCfg) -> Self {
        Self {
            path,
            poll_every: Duration::from_millis(cfg.poll_ms.max(20)),
            min_interval: Duration::from_millis(cfg.min_interval_ms),
            last_poll: Instant::now() - Duration::from_secs(3600),
            last_hash: None,
            last_reload: Instant::now() - Duration::from_secs(3600),
            pending_hash: None,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// One poll step. Returns `Some(result)` at most once per distinct content
    /// change, and never more often than the configured min-interval.
    /// `None` = no-op (identical content, throttled poll, or deferred by min-interval
    /// with the pending hash kept for a later poll).
    pub fn poll(&mut self) -> Option<Result<Config, String>> {
        let now = Instant::now();
        if now.duration_since(self.last_poll) < self.poll_every {
            return None;
        }
        self.last_poll = now;
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => return Some(Err(format!("cannot read {}: {e}", self.path.display()))),
        };
        let hash = hash_bytes(&bytes);
        if self.last_hash == Some(hash) && self.pending_hash != Some(hash) {
            return None; // content-hash no-op skip (identical rewrite)
        }
        // a change we have not acted on yet?
        let to_act = if self.pending_hash == Some(hash) {
            self.pending_hash
        } else if self.last_hash != Some(hash) {
            Some(hash)
        } else {
            None
        };
        let h = to_act?;
        if now.duration_since(self.last_reload) < self.min_interval {
            // defer: remember the pending content, reload on a later poll
            self.pending_hash = Some(h);
            return None;
        }
        self.last_reload = now;
        self.last_hash = Some(h);
        self.pending_hash = None;
        Some(Config::load(&self.path))
    }

    /// The hash of the last content this watch acted on (tests).
    pub fn last_hash(&self) -> Option<u64> {
        self.last_hash
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_json(regions: &str) -> String {
        format!(r#"{{"assignments":[{}]}}"#, regions)
    }

    #[test]
    fn identical_rewrite_is_a_noop() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ambilight.json");
        let body = cfg_json(r#"{"frame":"keys","selector":{"kind":"base"}}"#);
        std::fs::write(&p, &body).unwrap();
        let mut w = ConfigWatch::new(p.clone(), &WatchCfg::default());
        // first poll loads the initial content once
        assert!(w.poll().is_some(), "first sight of the file loads it");
        assert!(w.poll().is_none(), "immediate re-poll is throttled");
        // force past the poll interval
        w.last_poll -= Duration::from_secs(10);
        assert!(w.poll().is_none(), "same content -> no-op");
        // atomic rewrite with IDENTICAL content (temp+rename, same bytes)
        let tmp = dir.path().join("ambilight.json.tmp");
        std::fs::write(&tmp, &body).unwrap();
        std::fs::rename(&tmp, &p).unwrap();
        w.last_poll -= Duration::from_secs(10);
        assert!(w.poll().is_none(), "identical rewrite => no reload");
        assert_eq!(w.last_hash(), Some(hash_bytes(body.as_bytes())));
    }

    #[test]
    fn changed_content_reloads_once_and_min_interval_defers() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ambilight.json");
        std::fs::write(
            &p,
            cfg_json(r#"{"frame":"keys","selector":{"kind":"base"}}"#),
        )
        .unwrap();
        let mut w = ConfigWatch::new(p.clone(), &WatchCfg::default());
        assert!(w.poll().is_some());

        // change the content: with min_interval not yet elapsed (last_reload = now),
        // the poll defers and returns None, keeping the pending hash
        std::fs::write(
            &p,
            cfg_json(r#"{"frame":"dial","selector":{"kind":"dial"}}"#),
        )
        .unwrap();
        w.last_poll -= Duration::from_secs(10);
        assert!(
            w.poll().is_none(),
            "inside min-interval -> deferred, not reloaded"
        );
        assert!(w.pending_hash.is_some());
        // more polls inside the interval: still no reload
        w.last_poll -= Duration::from_secs(10);
        assert!(w.poll().is_none());
        // after the min interval: exactly one reload
        w.last_reload -= Duration::from_millis(600);
        w.last_poll -= Duration::from_secs(10);
        let r = w.poll().expect("reload after min-interval");
        let cfg = r.unwrap();
        assert_eq!(cfg.assignments[0].frame, "dial");
        // and never again for the same content
        w.last_poll -= Duration::from_secs(10);
        assert!(w.poll().is_none(), "same content never reloads twice");
    }

    #[test]
    fn broken_config_is_reported_once() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ambilight.json");
        std::fs::write(
            &p,
            cfg_json(r#"{"frame":"keys","selector":{"kind":"base"}}"#),
        )
        .unwrap();
        let mut w = ConfigWatch::new(p.clone(), &WatchCfg::default());
        assert!(w.poll().is_some());
        std::fs::write(&p, "{ not json").unwrap();
        w.last_reload -= Duration::from_secs(10);
        w.last_poll -= Duration::from_secs(10);
        let r = w.poll().expect("broken content still reported");
        assert!(r.is_err());
        w.last_poll -= Duration::from_secs(10);
        assert!(
            w.poll().is_none(),
            "broken content not retried until it changes again"
        );
    }
}
