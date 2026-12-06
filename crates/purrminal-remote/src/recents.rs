//! Last-connected bookkeeping, kept out of the user's config file
//! (`recents.toml` next to it) so connecting never rewrites their config.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Connected,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recent {
    /// Unix seconds.
    pub at: u64,
    pub count: u32,
    pub outcome: Outcome,
    /// Connection setup time in milliseconds, when it succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recents {
    #[serde(default)]
    pub profiles: BTreeMap<String, Recent>,
    /// Quick connect history, newest first.
    #[serde(default)]
    pub quick: Vec<String>,
}

pub const QUICK_HISTORY: usize = 12;

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Recents {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Atomic write (temp file + rename).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, path)
    }

    pub fn record(&mut self, id: &str, at: u64, outcome: Outcome, latency_ms: Option<u32>) {
        let e = self.profiles.entry(id.to_string()).or_insert(Recent { at, count: 0, outcome: Outcome::Connected, latency_ms: None });
        e.at = at;
        if outcome == Outcome::Connected {
            e.count += 1;
            e.latency_ms = latency_ms;
        }
        e.outcome = outcome;
    }

    pub fn record_quick(&mut self, input: &str) {
        let input = input.trim();
        if input.is_empty() {
            return;
        }
        self.quick.retain(|q| q != input);
        self.quick.insert(0, input.to_string());
        self.quick.truncate(QUICK_HISTORY);
    }

    pub fn get(&self, id: &str) -> Option<&Recent> {
        self.profiles.get(id)
    }

    /// Profile ids by most recent connection.
    pub fn most_recent(&self, limit: usize) -> Vec<&str> {
        let mut v: Vec<_> = self.profiles.iter().collect();
        v.sort_by(|a, b| b.1.at.cmp(&a.1.at).then(a.0.cmp(b.0)));
        v.into_iter().take(limit).map(|(k, _)| k.as_str()).collect()
    }

    /// Drop entries for profiles that no longer exist (quick ones stay).
    pub fn prune(&mut self, exists: impl Fn(&str) -> bool) {
        self.profiles.retain(|id, _| id.starts_with("quick:") || exists(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_and_order() {
        let mut r = Recents::default();
        r.record("a", 100, Outcome::Connected, Some(80));
        r.record("b", 200, Outcome::Failed("refused".into()), None);
        r.record("a", 300, Outcome::Connected, Some(60));
        assert_eq!(r.get("a").unwrap().count, 2);
        assert_eq!(r.get("a").unwrap().latency_ms, Some(60));
        assert_eq!(r.get("b").unwrap().count, 0);
        assert_eq!(r.most_recent(5), vec!["a", "b"]);
        r.record("a", 400, Outcome::Failed("x".into()), None);
        assert_eq!(r.get("a").unwrap().latency_ms, Some(60), "failure keeps the last good latency");
        r.prune(|id| id == "a");
        assert!(r.get("b").is_none());
    }

    #[test]
    fn quick_history_dedups_and_caps() {
        let mut r = Recents::default();
        for i in 0..20 {
            r.record_quick(&format!("h{i}"));
        }
        r.record_quick("h15");
        r.record_quick("  ");
        assert_eq!(r.quick.len(), QUICK_HISTORY);
        assert_eq!(r.quick[0], "h15");
        assert_eq!(r.quick.iter().filter(|q| *q == "h15").count(), 1);
    }

    #[test]
    fn roundtrip_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub/recents.toml");
        let mut r = Recents::default();
        r.record("ssh:x", 5, Outcome::Failed("timed out".into()), None);
        r.record_quick("u@h:2");
        r.save(&p).unwrap();
        assert_eq!(Recents::load(&p), r);
        assert_eq!(Recents::load(&dir.path().join("missing.toml")), Recents::default());
    }
}
