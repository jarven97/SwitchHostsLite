mod backup;
mod history;
mod profiles;
mod switches;
mod tree;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub use backup::{import, prepare_export};
pub use history::{History, HistoryEntry};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    #[default]
    Local,
    Remote,
    Folder,
    Group,
}

impl ItemKind {
    /// Whether items of this kind carry hosts text of their own.
    pub fn has_content(self) -> bool {
        matches!(self, Self::Local | Self::Remote)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderMode {
    /// Follows the top-level choice mode (`Store::multi_select`).
    #[default]
    Default,
    /// Enabling a child disables its siblings.
    Single,
    /// Any number of children may be enabled.
    Multi,
}

/// Where a dragged item lands relative to the row it is dropped on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPosition {
    Before,
    After,
    /// At the end of a folder's children.
    Inside,
}

impl DropPosition {
    /// The position for a pointer `y` pixels below the top of a row `height`
    /// high, as in SwitchHosts: halves for items, and quarters before and
    /// after the inside band for folders.
    pub fn at(y: f32, height: f32, folder: bool) -> Self {
        let edge = if folder { height / 4. } else { height / 2. };
        if y <= edge {
            Self::Before
        } else if y >= height - edge {
            Self::After
        } else {
            Self::Inside
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub kind: ItemKind,
    #[serde(default)]
    pub on: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Item>,
    #[serde(default)]
    pub folder_mode: FolderMode,
    #[serde(default)]
    pub collapsed: bool,
    /// Ids of content items (local or remote) whose content a group contributes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,
    /// Where a remote item fetches its content from.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Seconds between remote refreshes; 0 means manual only.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub refresh_interval: u64,
    /// Unix seconds of the last remote refresh attempt, success or not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refresh: Option<i64>,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl Item {
    pub fn new(kind: ItemKind, title: impl Into<String>) -> Self {
        Self {
            id: new_id(),
            title: title.into(),
            kind,
            ..Default::default()
        }
    }

    pub(crate) fn contains(&self, id: &str) -> bool {
        self.id == id || self.children.iter().any(|c| c.contains(id))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrashItem {
    pub item: Item,
    pub parent_id: Option<String>,
    pub deleted_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrashedProfile {
    pub profile: crate::browser::BrowserProfile,
    pub deleted_at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub items: Vec<Item>,
    #[serde(default)]
    pub trash: Vec<TrashItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<crate::browser::BrowserProfile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trash_profiles: Vec<TrashedProfile>,
    /// Whether multiple top-level items may be enabled at the same time.
    #[serde(default = "default_true")]
    pub multi_select: bool,
}

fn default_true() -> bool {
    true
}

pub fn data_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("SwitchHostsLite")
}

fn write_atomic_json(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    // Write a sibling file first, so a crash mid-write never leaves a truncated file.
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, bytes).with_context(|| format!("write {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("write {}", path.display()))
}

pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    write_atomic_json(path, &bytes)
}

pub(crate) fn write_json_compact(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    write_atomic_json(path, &bytes)
}

/// Serializes `data.json` writes across background saves and quit flushes so
/// an older snapshot can never overwrite a newer one.
static STORE_WRITE_LOCK: Mutex<u64> = Mutex::new(0);

/// Read a JSON file, or `default()` when it is missing or unreadable.
pub(crate) fn load_json<T: DeserializeOwned>(path: &Path, default: impl FnOnce() -> T) -> T {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|err| {
            eprintln!("failed to parse {}: {err}", path.display());
            // Keep the unreadable file, the next save would overwrite it.
            fs::rename(path, path.with_extension("json.bak")).ok();
            default()
        }),
        Err(_) => default(),
    }
}

impl Store {
    fn path() -> PathBuf {
        data_dir().join("data.json")
    }

    pub fn load() -> Self {
        load_json(&Self::path(), Self::with_defaults)
    }

    fn with_defaults() -> Self {
        Self {
            items: Vec::new(),
            trash: Vec::new(),
            profiles: Vec::new(),
            trash_profiles: Vec::new(),
            multi_select: true,
        }
    }

    pub fn save(&self) -> Result<()> {
        write_json_compact(&Self::path(), self)
    }

    pub fn save_if_latest(&self, seq: u64) -> Result<()> {
        let mut written = STORE_WRITE_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        if seq <= *written {
            return Ok(());
        }
        self.save()?;
        *written = seq;
        Ok(())
    }

    pub fn save_sync(&self, seq: u64) -> Result<()> {
        let mut written = STORE_WRITE_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        self.save()?;
        *written = (*written).max(seq);
        Ok(())
    }

    pub fn wait_pending_saves() {
        let _written = STORE_WRITE_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    }

    pub fn has_trash(&self) -> bool {
        !self.trash.is_empty() || !self.trash_profiles.is_empty()
    }
}

/// Number of lines that are neither blank nor comments.
pub fn count_rules(text: &str) -> usize {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .count()
}

pub fn now() -> i64 {
    chrono::Local::now().timestamp()
}

pub fn format_time(ts: i64) -> String {
    use chrono::TimeZone as _;
    chrono::Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

pub(crate) fn new_id() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let nanos = chrono::Local::now().timestamp_nanos_opt().unwrap_or_default();
    format!("{nanos:x}{:x}", SEQ.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use super::*;

    pub fn local(title: &str, content: &str, on: bool) -> Item {
        let mut item = Item::new(ItemKind::Local, title);
        item.content = content.into();
        item.on = on;
        item
    }

    pub fn folder(title: &str, mode: FolderMode, on: bool, children: Vec<Item>) -> Item {
        let mut item = Item::new(ItemKind::Folder, title);
        item.folder_mode = mode;
        item.on = on;
        item.children = children;
        item
    }

    pub fn make_store(items: Vec<Item>, multi_select: bool) -> Store {
        Store {
            items,
            trash: Vec::new(),
            profiles: Vec::new(),
            trash_profiles: Vec::new(),
            multi_select,
        }
    }

    pub fn id_of(store: &Store, title: &str) -> String {
        fn walk(items: &[Item], title: &str) -> Option<String> {
            items.iter().find_map(|i| {
                if i.title == title {
                    Some(i.id.clone())
                } else {
                    walk(&i.children, title)
                }
            })
        }
        walk(&store.items, title).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_items_start_off() {
        for kind in [ItemKind::Local, ItemKind::Folder, ItemKind::Group] {
            let item = Item::new(kind, "x");
            assert!(!item.on);
            assert_eq!(item.folder_mode, FolderMode::Default);
        }
    }

    #[test]
    fn fresh_store_has_no_items() {
        let path = std::env::temp_dir().join(format!("shl-missing-{}.json", new_id()));
        let store = load_json(&path, Store::with_defaults);
        assert!(store.items.is_empty() && store.trash.is_empty());
        assert!(store.multi_select);
        assert!(!store.has_trash());
        assert!(!path.exists());
    }
}
