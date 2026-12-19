#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports, unused_mut))]

pub mod app;
pub mod autostart;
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
#[cfg(any(target_os = "macos", windows))]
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

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = Self::load_extra(path)? {
            return Ok(Some(bytes));
        }
        #[cfg(not(target_family = "wasm"))]
        {
            gpui_kit::assets::Assets.load(path)
        }
        #[cfg(target_family = "wasm")]
        {
            gpui_kit::assets::Assets::new(String::new()).load(path)
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = Self::list_extra(path)?;
        #[cfg(not(target_family = "wasm"))]
        {
            paths.extend(gpui_kit::assets::Assets.list(path)?);
        }
        #[cfg(target_family = "wasm")]
        {
            paths.extend(gpui_kit::assets::Assets::new(String::new()).list(path)?);
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// Initializes SwitchHostsLite's settings, themes, and keybindings inside a host
/// GPUI application that has already called `gpui_kit::init(cx)`.
pub fn init_workbench(cx: &mut App) {
    themes::load(cx);
    cx.set_global(settings::Settings::load());
    app::bind_keys(cx);
}

/// Creates a `SwitchHostsApp` view with explicit [`app::HostOptions`] for mounting
/// inside a custom host shell (such as Playground Web OS) without creating a new
/// native OS window.
pub fn create_app_with_options(
    options: app::HostOptions,
    window: &mut Window,
    cx: &mut App,
) -> Entity<app::SwitchHostsApp> {
    cx.new(|cx| app::SwitchHostsApp::new_with_options(options, window, cx))
}

/// Returns the current system/virtual hosts content (for status bar previews).
pub fn current_hosts_text() -> String {
    hosts::read_system()
}

/// Clears browser `localStorage` demo state on WASM so the next load re-seeds defaults.
#[cfg(target_family = "wasm")]
pub fn reset_demo_storage() {
    hosts::reset_virtual_hosts();
    store::reset_wasm_storage();
}
