//! Browser-scoped hosts: Chromium `--host-resolver-rules` profiles that never
//! touch the system hosts file.

mod prefs;
mod process;
mod rules;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store::new_id;

pub use prefs::read_identity;
#[cfg(any(target_os = "macos", windows))]
pub use prefs::sync_prefs;
pub use process::{clean_stale, default_running, running_profiles, spawn, stop};
pub use rules::{
    Block, block_reason, build_cmd, ephemeral_dir, has_tile_mark, mappings, mark_color,
    user_data_dir,
};

const REV_LIMIT: usize = 20;

/// Windows `CreateProcess` caps the command line at 32767 characters; leave
/// headroom. Unix `ARG_MAX` is far larger but still bounded.
pub fn cmd_limit() -> usize {
    if cfg!(windows) { 32_000 } else { 262_144 }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserKind {
    #[default]
    // Older backups may still say "brave"; load those as Chrome rather than
    // failing the whole data file.
    #[serde(alias = "brave")]
    Chrome,
    Edge,
}

impl BrowserKind {
    pub const ALL: [Self; 2] = [Self::Chrome, Self::Edge];

    pub fn name(self) -> &'static str {
        match self {
            Self::Chrome => "Google Chrome",
            Self::Edge => "Microsoft Edge",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::Chrome => "Chrome",
            Self::Edge => "Edge",
        }
    }

    /// Incognito / InPrivate CLI switch for this browser.
    pub fn private_arg(self) -> &'static str {
        match self {
            Self::Chrome => "--incognito",
            Self::Edge => "--inprivate",
        }
    }

    /// macOS app bundle and process name.
    #[cfg(target_os = "macos")]
    pub(super) fn bundle(self) -> &'static str {
        match self {
            Self::Chrome => "Google Chrome",
            Self::Edge => "Microsoft Edge",
        }
    }

    pub(super) fn exe_name(self) -> &'static str {
        match self {
            Self::Chrome => "chrome.exe",
            Self::Edge => "msedge.exe",
        }
    }

    /// Windows install layout below Program Files and LOCALAPPDATA.
    #[cfg(any(windows, test))]
    pub(super) fn windows_dirs(self) -> (&'static str, &'static str) {
        match self {
            Self::Chrome => ("Google", "Chrome"),
            Self::Edge => ("Microsoft", "Edge"),
        }
    }

    /// Install locations probed in order, per platform.
    fn candidates(self) -> Vec<PathBuf> {
        #[cfg(target_os = "macos")]
        {
            let mut roots = vec![PathBuf::from("/Applications")];
            if let Some(home) = dirs::home_dir() {
                roots.push(home.join("Applications"));
            }
            roots
                .into_iter()
                .map(|root| {
                    root.join(format!("{}.app", self.bundle()))
                        .join("Contents/MacOS")
                        .join(self.bundle())
                })
                .collect()
        }
        #[cfg(windows)]
        {
            windows_candidates(
                self,
                &std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into()),
                &std::env::var("ProgramFiles(x86)")
                    .unwrap_or_else(|_| r"C:\Program Files (x86)".into()),
                &std::env::var("LOCALAPPDATA").unwrap_or_default(),
            )
        }
        #[cfg(target_os = "linux")]
        {
            linux_candidates(self)
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        {
            Vec::new()
        }
    }

    /// The first candidate that exists, or `None` when the browser is missing.
    pub fn detected_path(self) -> Option<PathBuf> {
        self.candidates().into_iter().find(|path| path.exists())
    }

    fn default_path(self) -> PathBuf {
        self.candidates()
            .into_iter()
            .next()
            .unwrap_or_else(|| PathBuf::from(self.exe_name()))
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_candidates(kind: BrowserKind) -> Vec<PathBuf> {
    let paths: &[&str] = match kind {
        BrowserKind::Chrome => &[
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/snap/bin/chromium",
            "/usr/local/bin/google-chrome",
        ],
        BrowserKind::Edge => &[
            "/usr/bin/microsoft-edge",
            "/usr/bin/microsoft-edge-stable",
            "/usr/bin/microsoft-edge-beta",
        ],
    };
    paths.iter().map(PathBuf::from).collect()
}

#[cfg(any(windows, test))]
fn windows_candidates(kind: BrowserKind, files: &str, files_x86: &str, local: &str) -> Vec<PathBuf> {
    let (company, product) = kind.windows_dirs();
    let mut roots = vec![PathBuf::from(files), PathBuf::from(files_x86)];
    if !local.is_empty() {
        roots.push(PathBuf::from(local));
    }
    roots
        .into_iter()
        .map(|root| {
            root.join(company)
                .join(product)
                .join("Application")
                .join(kind.exe_name())
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfileMode {
    /// Own persistent `--user-data-dir`, logins survive restarts.
    #[default]
    Independent,
    /// Incognito / InPrivate in a temp dir the app deletes once the browser exits.
    Ephemeral,
    /// The browser's everyday profile; flags need a fully quit browser.
    Default,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RevKind {
    #[default]
    Mode,
    Browser,
    Name,
    Path,
    Color,
    Image,
    /// The hosts switches changed.
    Selection,
    /// Snapshot taken right before restoring an older revision.
    Restore,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProfileSnapshot {
    pub name: String,
    #[serde(default)]
    pub browser: BrowserKind,
    #[serde(default)]
    pub mode: ProfileMode,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub switches: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tile_color: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom_image: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProfileRev {
    pub id: String,
    pub created_at: i64,
    #[serde(default)]
    pub kind: RevKind,
    pub snapshot: ProfileSnapshot,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub browser: BrowserKind,
    #[serde(default)]
    pub mode: ProfileMode,
    /// Manual executable override for portable or custom installs.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// Ids switched on in this profile, with the same folder and group rules
    /// as the hosts list but independent of the system switches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub switches: Vec<String>,
    /// Folders collapsed in this profile's hosts tree.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collapsed: Vec<String>,
    /// Personalization color of the launch marks (window tint, Dock tile,
    /// taskbar badge). `None` leaves the browser unmarked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tile_color: Option<[u8; 3]>,
    /// A user picture replaces the composited icon mark.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom_image: bool,
    /// The name pushed to the browser at its last launch. On exit a name read
    /// back from the browser is adopted only when it differs from this, so a
    /// rename made inside the browser wins but the app's own edits are kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_name: Option<String>,
    /// The color pushed to the browser at its last launch (see `last_synced_name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_color: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revs: Vec<ProfileRev>,
}

/// Preset mark colors, assigned round-robin to new profiles.
pub const TILE_PALETTE: [[u8; 3]; 8] = [
    [229, 72, 77],
    [242, 140, 40],
    [247, 197, 45],
    [70, 168, 96],
    [38, 166, 154],
    [52, 120, 246],
    [124, 92, 232],
    [214, 84, 168],
];

/// The stored mark is opaque sRGB bytes; the color picker works in Hsla.
pub fn color_to_hsla(color: [u8; 3]) -> gpui_kit::Hsla {
    let [r, g, b] = color.map(|c| f32::from(c) / 255.);
    gpui_kit::Rgba { r, g, b, a: 1. }.into()
}

pub fn hsla_to_color(value: gpui_kit::Hsla) -> [u8; 3] {
    let rgb = value.to_rgb();
    [rgb.r, rgb.g, rgb.b].map(|c| (c * 255.).round() as u8)
}

impl BrowserProfile {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: new_id(),
            name: name.into(),
            browser: BrowserKind::default(),
            mode: ProfileMode::default(),
            path: String::new(),
            switches: Vec::new(),
            collapsed: Vec::new(),
            tile_color: None,
            custom_image: false,
            last_synced_name: None,
            last_synced_color: None,
            revs: Vec::new(),
        }
    }

    pub fn snapshot(&self) -> ProfileSnapshot {
        ProfileSnapshot {
            name: self.name.clone(),
            browser: self.browser,
            mode: self.mode,
            path: self.path.clone(),
            switches: self.switches.clone(),
            tile_color: self.tile_color,
            custom_image: self.custom_image,
        }
    }

    pub fn apply_snapshot(&mut self, snapshot: &ProfileSnapshot) {
        self.name = snapshot.name.clone();
        self.browser = snapshot.browser;
        self.mode = snapshot.mode;
        self.path = snapshot.path.clone();
        self.switches = snapshot.switches.clone();
        self.tile_color = snapshot.tile_color;
        self.custom_image = snapshot.custom_image;
    }

    pub fn push_rev(&mut self, kind: RevKind) {
        let snapshot = self.snapshot();
        self.push_rev_snapshot(kind, snapshot);
    }

    /// Record a state taken before a change, so restoring it is possible.
    pub fn push_rev_snapshot(&mut self, kind: RevKind, snapshot: ProfileSnapshot) {
        self.revs.insert(
            0,
            ProfileRev {
                id: new_id(),
                created_at: chrono::Local::now().timestamp(),
                kind,
                snapshot,
            },
        );
        self.revs.truncate(REV_LIMIT);
    }

    /// The executable to launch: the manual override, else auto detection.
    pub fn executable(&self) -> Option<PathBuf> {
        let manual = self.path.trim();
        if manual.is_empty() {
            self.browser.detected_path()
        } else if manual.starts_with(r"\\") || manual.starts_with("//") {
            None
        } else {
            Some(PathBuf::from(manual))
        }
    }

    pub fn display_executable(&self) -> PathBuf {
        self.executable().unwrap_or_else(|| self.browser.default_path())
    }
}

/// The executable inside a macOS `.app` bundle: the file named like the
/// bundle, else the first file in `Contents/MacOS`. `None` without that dir.
pub fn app_executable(app: &Path) -> Option<PathBuf> {
    let stem = app.file_stem()?;
    let mut first = None;
    for entry in std::fs::read_dir(app.join("Contents/MacOS")).ok()? {
        let path = entry.ok()?.path();
        if !path.is_file() {
            continue;
        }
        if path.file_stem().is_some_and(|name| name == stem) {
            return Some(path);
        }
        first.get_or_insert(path);
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_path_overrides_detection() {
        let mut profile = BrowserProfile::new("p");
        profile.path = "/opt/custom/chrome".into();
        assert_eq!(profile.executable(), Some(PathBuf::from("/opt/custom/chrome")));
        let cmd = build_cmd(
            &profile,
            &[("a".into(), "1.2.3.4".into())],
            Path::new("/d"),
            Path::new("/t"),
            None,
        );
        assert!(cmd.starts_with("\"/opt/custom/chrome\""));
        profile.path = "   ".into();
        assert_eq!(profile.executable(), profile.browser.detected_path());
    }

    #[test]
    fn app_executable_prefers_the_bundle_name() {
        let dir = std::env::temp_dir().join(format!("shl-appexe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = dir.join("Fake Browser.app");
        let macos = app.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        assert_eq!(app_executable(&app), None);
        std::fs::write(macos.join("helper"), b"").unwrap();
        std::fs::write(macos.join("Fake Browser"), b"").unwrap();
        assert_eq!(app_executable(&app), Some(macos.join("Fake Browser")));
        std::fs::remove_file(macos.join("Fake Browser")).unwrap();
        assert_eq!(app_executable(&app), Some(macos.join("helper")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_carries_the_manual_path() {
        let mut profile = BrowserProfile::new("p");
        profile.path = "/opt/chrome".into();
        profile.push_rev(RevKind::Path);
        profile.path = String::new();
        let rev = profile.revs.first().unwrap().clone();
        assert_eq!(rev.snapshot.path, "/opt/chrome");
        profile.apply_snapshot(&rev.snapshot);
        assert_eq!(profile.path, "/opt/chrome");
    }

    #[test]
    fn snapshot_carries_the_switches() {
        let mut profile = BrowserProfile::new("p");
        profile.switches = vec!["a".into()];
        profile.push_rev(RevKind::Selection);
        profile.switches = vec!["b".into()];
        let rev = profile.revs.first().unwrap().clone();
        assert_eq!(rev.snapshot.switches, ["a"]);
        profile.apply_snapshot(&rev.snapshot);
        assert_eq!(profile.switches, ["a"]);
    }

    #[test]
    fn revs_are_capped() {
        let mut profile = BrowserProfile::new("p");
        for _ in 0..(REV_LIMIT + 5) {
            profile.push_rev(RevKind::Mode);
        }
        assert_eq!(profile.revs.len(), REV_LIMIT);
    }

    #[test]
    fn windows_candidates_cover_both_program_files_and_local() {
        let paths = windows_candidates(BrowserKind::Chrome, r"C:\PF", r"C:\PF86", r"C:\Local");
        assert_eq!(paths.len(), 3);
        let first = paths[0].to_string_lossy().replace('\\', "/");
        assert!(first.ends_with("Google/Chrome/Application/chrome.exe"), "{first}");
        assert!(paths[2].starts_with(r"C:\Local"));
        let paths = windows_candidates(BrowserKind::Edge, r"C:\PF", r"C:\PF86", "");
        assert_eq!(paths.len(), 2);
        assert!(
            paths[0]
                .to_string_lossy()
                .replace('\\', "/")
                .ends_with("Microsoft/Edge/Application/msedge.exe")
        );
    }

    #[test]
    fn linux_candidates_cover_chrome_chromium_and_edge() {
        let chrome = linux_candidates(BrowserKind::Chrome);
        assert!(chrome.iter().any(|p| p == Path::new("/usr/bin/google-chrome")));
        assert!(chrome.iter().any(|p| p == Path::new("/usr/bin/chromium")));
        let edge = linux_candidates(BrowserKind::Edge);
        assert!(edge.iter().any(|p| p == Path::new("/usr/bin/microsoft-edge")));
    }

    #[test]
    fn legacy_brave_kind_deserializes_as_chrome() {
        let kind: BrowserKind = serde_json::from_str("\"brave\"").unwrap();
        assert_eq!(kind, BrowserKind::Chrome);
    }

    #[test]
    fn private_arg_matches_browser_kind() {
        assert_eq!(BrowserKind::Chrome.private_arg(), "--incognito");
        assert_eq!(BrowserKind::Edge.private_arg(), "--inprivate");
    }

    #[test]
    fn cmd_limit_matches_platform() {
        if cfg!(windows) {
            assert_eq!(cmd_limit(), 32_000);
        } else {
            assert_eq!(cmd_limit(), 262_144);
        }
    }

    #[test]
    fn snapshot_carries_the_color() {
        let mut profile = BrowserProfile::new("p");
        profile.tile_color = Some(TILE_PALETTE[2]);
        profile.custom_image = true;
        profile.push_rev(RevKind::Color);
        profile.tile_color = None;
        profile.custom_image = false;
        let rev = profile.revs.first().unwrap().clone();
        assert_eq!(rev.kind, RevKind::Color);
        assert_eq!(rev.snapshot.tile_color, Some(TILE_PALETTE[2]));
        assert!(rev.snapshot.custom_image);
        profile.apply_snapshot(&rev.snapshot);
        assert_eq!(profile.tile_color, Some(TILE_PALETTE[2]));
        assert!(profile.custom_image);
    }

    #[test]
    fn mark_color_round_trips_through_the_picker() {
        for color in TILE_PALETTE {
            assert_eq!(hsla_to_color(color_to_hsla(color)), color);
        }
    }

    #[test]
    fn custom_image_defaults_off_and_is_skipped_when_off() {
        let profile: BrowserProfile = serde_json::from_str(r#"{"id":"p1","name":"p"}"#).unwrap();
        assert!(!profile.custom_image);
        let text = serde_json::to_string(&profile).unwrap();
        assert!(!text.contains("custom_image"));
    }
}
