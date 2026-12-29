//! Platform backend boundary decoupling `switch-hosts-workbench` from
//! direct OS filesystem, locale, and native dialog assumptions so embedders
//! (such as browser/WASM hosts or virtual demos) can inject their own storage
//! and hosts service explicitly without global mutable singletons.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use anyhow::Result;
use gpui_kit::{App, Global};

/// Modification stamp of the system or virtual hosts source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostsStamp {
    File { modified: SystemTime, len: u64 },
    Revision(u64),
}

/// Host backend supplying storage, hosts access, locale detection, and backup
/// file I/O for the SwitchHostsLite workbench.
pub trait WorkbenchBackend: Send + Sync {
    fn data_dir(&self) -> PathBuf;
    fn read_storage(&self, path: &Path) -> Option<String>;
    fn write_storage(&self, path: &Path, bytes: &[u8]) -> Result<()>;

    fn on_corrupt_storage(&self, _path: &Path) {}

    fn default_store(&self) -> crate::store::Store {
        crate::store::Store {
            items: Vec::new(),
            trash: Vec::new(),
            profiles: Vec::new(),
            trash_profiles: Vec::new(),
            multi_select: true,
        }
    }

    fn list_user_theme_files(&self, _dir: &Path) -> Vec<(PathBuf, String)> {
        Vec::new()
    }

    fn hosts_stamp(&self) -> Option<HostsStamp>;
    fn read_system_hosts(&self) -> String;
    fn read_current_hosts(&self) -> Result<String>;
    fn write_hosts_raw(&self, content: &str) -> Result<()>;

    fn system_locale(&self) -> Option<String> {
        None
    }

    fn default_export_dir(&self) -> PathBuf {
        PathBuf::from(".")
    }

    /// Optional custom backup export handler (for example, browser Blob download).
    /// Return `None` to fall back to the default save-file prompt.
    fn export_backup(
        &self,
        _filename: &str,
        _build_bytes: &mut dyn FnMut() -> Result<Vec<u8>>,
    ) -> Option<Result<()>> {
        None
    }

    /// Optional custom backup import picker (for example, browser `<input type="file">`).
    /// Return `None` to fall back to the default open-file prompt.
    fn pick_import_backup(
        &self,
        _max_bytes: u64,
    ) -> Option<futures_channel::oneshot::Receiver<Result<String>>> {
        None
    }
}

/// Per-GPUI-[`App`] service handle storing the explicitly injected
/// [`WorkbenchBackend`] for that app instance.
#[derive(Clone)]
pub struct WorkbenchService(pub Arc<dyn WorkbenchBackend>);

impl Global for WorkbenchService {}

impl WorkbenchService {
    pub fn new(backend: Arc<dyn WorkbenchBackend>) -> Self {
        Self(backend)
    }

    pub fn desktop() -> Self {
        Self(Arc::new(DesktopBackend))
    }

    pub fn backend(&self) -> &Arc<dyn WorkbenchBackend> {
        &self.0
    }

    pub fn from_app(cx: &App) -> Arc<dyn WorkbenchBackend> {
        cx.try_global::<Self>()
            .map(|s| Arc::clone(&s.0))
            .unwrap_or_else(|| Arc::new(DesktopBackend))
    }
}

/// Default native OS backend reading and writing real local files and hosts.
#[derive(Clone, Copy, Debug, Default)]
pub struct DesktopBackend;

impl WorkbenchBackend for DesktopBackend {
    fn data_dir(&self) -> PathBuf {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        {
            dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("SwitchHostsLite")
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            PathBuf::from(".")
        }
    }

    fn read_storage(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn write_storage(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        crate::store::write_file_atomic(path, bytes)
    }

    fn on_corrupt_storage(&self, path: &Path) {
        let _ = std::fs::rename(path, path.with_extension("json.bak"));
    }

    fn list_user_theme_files(&self, dir: &Path) -> Vec<(PathBuf, String)> {
        crate::themes::read_theme_dir(dir)
    }

    fn hosts_stamp(&self) -> Option<HostsStamp> {
        crate::hosts::desktop_stamp()
    }

    fn read_system_hosts(&self) -> String {
        crate::hosts::desktop_read_system()
    }

    fn read_current_hosts(&self) -> Result<String> {
        crate::hosts::desktop_read_current()
    }

    fn write_hosts_raw(&self, content: &str) -> Result<()> {
        crate::hosts::desktop_write_raw(content)
    }

    fn system_locale(&self) -> Option<String> {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        {
            sys_locale::get_locale()
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            None
        }
    }

    fn default_export_dir(&self) -> PathBuf {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        {
            dirs::document_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("."))
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            PathBuf::from(".")
        }
    }
}
