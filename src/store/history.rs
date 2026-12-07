use std::{fs, path::PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{data_dir, new_id, now, write_json};

const HISTORY_LIMIT: usize = 50;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub content: String,
    pub created_at: i64,
    #[serde(skip)]
    line_count: std::cell::OnceCell<usize>,
}

impl HistoryEntry {
    pub fn line_count(&self) -> usize {
        *self.line_count.get_or_init(|| self.content.lines().count())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct History {
    pub entries: Vec<HistoryEntry>,
}

impl History {
    fn path() -> PathBuf {
        data_dir().join("history.json")
    }

    pub fn load() -> Self {
        fs::read_to_string(Self::path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        write_json(&Self::path(), self)
    }

    /// Record a write of the system hosts from `previous` to `next`: both are
    /// pushed, each skipped when it equals the newest entry, and nothing is
    /// recorded when the content did not change. Returns whether any entry
    /// was added.
    pub fn record_change(&mut self, previous: &str, next: &str) -> bool {
        if previous == next {
            return false;
        }
        let pushed = self.record(previous);
        self.record(next) || pushed
    }

    /// Record `content` as the newest entry unless it equals the latest one.
    fn record(&mut self, content: &str) -> bool {
        if self.entries.first().is_some_and(|e| e.content == content) {
            return false;
        }
        self.entries.insert(
            0,
            HistoryEntry {
                id: new_id(),
                content: content.to_string(),
                created_at: now(),
                line_count: Default::default(),
            },
        );
        self.entries.truncate(HISTORY_LIMIT);
        true
    }

    pub fn remove(&mut self, id: &str) {
        self.entries.retain(|e| e.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contents(history: &History) -> Vec<&str> {
        history.entries.iter().map(|e| e.content.as_str()).collect()
    }

    #[test]
    fn history_records_nothing_for_unchanged_content() {
        let mut history = History::default();
        assert!(!history.record_change("a", "a"));
        assert!(history.entries.is_empty());
    }

    #[test]
    fn history_records_previous_then_next() {
        let mut history = History::default();
        assert!(history.record_change("a", "b"));
        assert_eq!(contents(&history), ["b", "a"]);

        assert!(history.record_change("b", "c"));
        assert_eq!(contents(&history), ["c", "b", "a"]);

        // Changed outside the app since the last write.
        assert!(history.record_change("x", "y"));
        assert_eq!(contents(&history), ["y", "x", "c", "b", "a"]);

        assert!(!history.record_change("y", "y"));
        assert!(history.record_change("x", "y"));
        assert_eq!(contents(&history), ["y", "x", "y", "x", "c", "b", "a"]);
    }

    #[test]
    fn history_keeps_the_newest_entries() {
        let mut history = History::default();
        for i in 0..HISTORY_LIMIT {
            history.record_change(&i.to_string(), &(i + 1).to_string());
        }
        assert_eq!(history.entries.len(), HISTORY_LIMIT);
        let oldest = history.entries.last().unwrap().id.clone();
        history.remove(&oldest);
        assert_eq!(history.entries.len(), HISTORY_LIMIT - 1);
    }
}
