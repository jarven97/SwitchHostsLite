pub mod app;
pub mod autostart;
pub mod backend;
pub mod browser;
pub mod dock;
pub mod editor_ops;
pub mod highlight;
pub mod hosts;
pub mod http;
pub mod i18n;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod panels;
pub mod platform;
pub mod remote;
pub mod settings;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod singleton;
pub mod store;
pub mod switchhosts;
pub mod themes;
pub mod tile;
#[cfg(any(target_os = "macos", windows))]
pub mod tray;
pub mod updater;
#[cfg(windows)]
pub mod winicon;
#[cfg(windows)]
pub mod windows;

use std::borrow::Cow;

use gpui_kit::assets::icon_assets;
use gpui_kit::*;

actions!(switch_hosts, [Quit]);

rust_i18n::i18n!("../../locales", fallback = "en");

// Icons used by the app that are not in the default component bundle.
icon_assets!(ExtraIcons, [
    Clock, Globe, Layers, List, Lock, Monitor, Pencil, PencilLine, Play, RefreshCw, RotateCcw, Save, Square, Trash
]);

// The bundle icons (icns/ico) are not assets gpui can load; the About dialog
// shows this copy.
pub(crate) const ABOUT_ICON: &str = "icons/app-icon.png";

pub struct AppAssets;

impl AppAssets {
    /// Load only SwitchHostsLite-specific assets (`ABOUT_ICON` + `ExtraIcons`),
    /// allowing host shells to compose this without duplicating base `gpui-kit` assets.
    pub fn load_extra(path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == ABOUT_ICON {
            return Ok(Some(Cow::Borrowed(include_bytes!("../../../assets/icon.png"))));
        }
        ExtraIcons.load(path)
    }

    pub fn list_extra(path: &str) -> Result<Vec<SharedString>> {
        let mut paths = ExtraIcons.list(path)?;
        if ABOUT_ICON.starts_with(path) {
            paths.push(ABOUT_ICON.into());
        }
        Ok(paths)
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = Self::load_extra(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = Self::list_extra(path)?;
        paths.extend(gpui_kit::assets::Assets.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// Initializes SwitchHostsLite's backend service, settings, themes, and
/// keybindings inside a host GPUI application that has already called
/// `gpui_kit::init(cx)`.
pub fn init_workbench(backend: std::sync::Arc<dyn backend::WorkbenchBackend>, cx: &mut App) {
    cx.set_global(backend::WorkbenchService::new(std::sync::Arc::clone(&backend)));
    themes::load(&*backend, cx);
    cx.set_global(settings::Settings::load(&*backend));
    app::bind_keys(cx);
}

/// Replaces the active per-`App` backend service and reloads settings
/// without re-registering themes or keybindings (for example, after resetting
/// an embedded demo session).
pub fn replace_workbench_backend(
    backend: std::sync::Arc<dyn backend::WorkbenchBackend>,
    cx: &mut App,
) {
    cx.set_global(backend::WorkbenchService::new(std::sync::Arc::clone(&backend)));
    cx.set_global(settings::Settings::load(&*backend));
}

/// Creates a `SwitchHostsApp` view with an explicit backend and [`app::HostOptions`]
/// for mounting inside a custom host shell without creating a native OS window.
pub fn create_app_with_backend(
    backend: std::sync::Arc<dyn backend::WorkbenchBackend>,
    options: app::HostOptions,
    window: &mut Window,
    cx: &mut App,
) -> Entity<app::SwitchHostsApp> {
    cx.new(|cx| app::SwitchHostsApp::new_with_backend(backend, options, window, cx))
}

/// Returns the current system/virtual hosts content (for status bar previews).
pub fn current_hosts_text(backend: &dyn backend::WorkbenchBackend) -> String {
    hosts::read_system(backend)
}
