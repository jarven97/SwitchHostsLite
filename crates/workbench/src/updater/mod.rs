//! Update checks and self-updates from the GitHub releases of this app.
//!
//! Every release carries a `latest.json` manifest naming one package per
//! platform with its size and SHA-256 (see `.github/workflows/release.yml`).
//! An update downloads that package and verifies it, then waits for the user:
//! Windows installs the `-setup.exe` over the running app and restarts on
//! click, macOS saves the disk image into a folder the user picked and leaves
//! the installation to them.

mod download;
mod install;
mod ui;
mod version;

use std::collections::HashMap;
use std::time::Duration;

use serde::Deserialize;

#[cfg(target_os = "windows")]
pub use install::run_update_installer_helper;
pub use ui::{check, init};
pub use version::is_configured;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub(super) const STARTUP_DELAY: Duration = Duration::from_secs(5);
pub(super) const CHECK_INTERVAL_SECS: i64 = 24 * 60 * 60;
pub(super) const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
pub(super) const MANIFEST_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
pub(super) const MAX_MANIFEST_BYTES: u64 = 1 << 20;
pub(super) const MAX_NOTES_CHARS: usize = 4000;

/// Where releases are looked up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Source {
    pub manifest_url: String,
    pub page_url: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub assets: HashMap<String, Asset>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(super) struct Asset {
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

/// A release newer than the running app.
#[derive(Clone, Debug)]
pub(super) struct Release {
    pub version: String,
    pub notes: String,
    /// The archive for this platform, `None` when the release has none.
    pub asset: Option<Asset>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ReleaseEntry {
    pub tag_name: String,
    pub html_url: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<EntryAsset>,
}

#[derive(Debug, Deserialize)]
pub(super) struct EntryAsset {
    pub name: String,
    pub browser_download_url: String,
}
