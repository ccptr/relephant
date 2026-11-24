//! Usage history used to boost frequently/recently activated items.
//! Port of Go elephant's `pkg/common/history`, persisted as JSON.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Action name the server appends to items carrying [`STATE_HISTORY`].
pub const ACTION_DELETE: &str = "erase_history";
/// State tag for items whose score was boosted by history.
pub const STATE_HISTORY: &str = "history";

/// Cap on the per-(query, item) counter, so old favourites can be overtaken.
const MAX_AMOUNT: u32 = 10;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    /// Unix seconds.
    last_used: u64,
    amount: u32,
}

/// query -> identifier -> usage
type Data = HashMap<String, HashMap<String, Entry>>;

pub struct History {
    path: PathBuf,
    data: Mutex<Data>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl History {
    /// Load from `path` (missing or corrupt file → empty history).
    pub fn load(path: impl Into<PathBuf>) -> History {
        let path = path.into();
        let data = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        History {
            path,
            data: Mutex::new(data),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn save(&self, query: &str, identifier: &str) {
        let mut data = self.data.lock().unwrap();
        let e = data
            .entry(query.to_string())
            .or_default()
            .entry(identifier.to_string())
            .or_insert(Entry {
                last_used: 0,
                amount: 0,
            });
        e.last_used = now();
        e.amount = (e.amount + 1).min(MAX_AMOUNT);
        self.write(&data);
    }

    pub fn remove(&self, identifier: &str) {
        let mut data = self.data.lock().unwrap();
        for v in data.values_mut() {
            v.remove(identifier);
        }
        data.retain(|_, v| !v.is_empty());
        self.write(&data);
    }

    fn write(&self, data: &Data) {
        let Ok(json) = serde_json::to_vec(data) else {
            return;
        };
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Write-then-rename so a crash never leaves a truncated file.
        let tmp = self.path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
    }

    /// (total amount, most recent use, query length delta)
    fn usage(&self, query: &str, identifier: &str) -> (u32, u64, usize) {
        let data = self.data.lock().unwrap();
        let mut amount = 0;
        let mut last = 0;
        let mut delta: Option<usize> = None;

        for (k, v) in data.iter() {
            let related = query.is_empty() || query.starts_with(k.as_str()) || k.starts_with(query);
            if !related {
                continue;
            }
            if let Some(e) = v.get(identifier) {
                amount += e.amount;
                last = last.max(e.last_used);
                if !query.is_empty() {
                    let d = k.len().abs_diff(query.len());
                    delta = Some(delta.map_or(d, |old| old.min(d)));
                }
            }
        }
        (amount, last, delta.unwrap_or(0))
    }

    /// Score boost for `identifier` under `query`; 0 when never used.
    ///
    /// Each related use is worth up to 10 points, minus one per day since the
    /// last use, divided by how far the stored query is from the current one.
    pub fn usage_score(&self, query: &str, identifier: &str) -> i32 {
        let (amount, last, delta) = self.usage(query, identifier);
        if amount == 0 {
            return 0;
        }
        let days = (now().saturating_sub(last) / 86_400) as i64;
        let base = 10 - days;
        let res = (base * amount as i64).max(1);
        let res = if delta != 0 { res / delta as i64 } else { res };
        res.clamp(0, i32::MAX as i64) as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("relephant-sdk-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn scores_and_persists() {
        let p = tmp("h1.json");
        let _ = std::fs::remove_file(&p);
        let h = History::load(&p);
        assert_eq!(h.usage_score("fi", "firefox"), 0);

        h.save("fi", "firefox");
        h.save("fi", "firefox");
        assert_eq!(h.usage_score("fi", "firefox"), 20);
        // Prefix-related queries count, divided by the length delta.
        assert_eq!(h.usage_score("fire", "firefox"), 10);
        assert_eq!(h.usage_score("x", "firefox"), 0);
        assert_eq!(h.usage_score("", "firefox"), 20);

        let h2 = History::load(&p);
        assert_eq!(h2.usage_score("fi", "firefox"), 20);
        h2.remove("firefox");
        assert_eq!(History::load(&p).usage_score("fi", "firefox"), 0);
    }

    #[test]
    fn amount_is_capped() {
        let p = tmp("h2.json");
        let _ = std::fs::remove_file(&p);
        let h = History::load(&p);
        for _ in 0..20 {
            h.save("", "a");
        }
        assert_eq!(h.usage_score("", "a"), 100);
    }
}
