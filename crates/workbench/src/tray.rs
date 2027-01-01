//! Cross-platform system tray icon powered by `tray-icon`.
//!
//! Closing the main window destroys it to release GPU and UI memory while the
//! process stays resident in the tray (and on macOS drops its Dock tile).
//! Reopening from the tray, Dock, or a second-instance wake recreates the main
//! window via the registered opener callback.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use futures_channel::mpsc;
use gpui_kit::{App, Global};
use rust_i18n::t;
#[cfg(windows)]
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem},
};

#[cfg(target_os = "macos")]
const ICON_SIZE: u32 = 36;
#[cfg(not(target_os = "macos"))]
const ICON_SIZE: u32 = 32;

#[cfg(target_os = "macos")]
const ICON_BYTES: &[u8] = include_bytes!("../../../assets/tray-template.png");
#[cfg(not(target_os = "macos"))]
const ICON_BYTES: &[u8] = include_bytes!("../../../assets/icon.png");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrayCommand {
    Show,
    Quit,
}

impl TrayCommand {
    const ITEMS: [(Self, &'static str); 2] = [(Self::Show, "show"), (Self::Quit, "quit")];

    fn from_id(id: &str) -> Option<Self> {
        Self::ITEMS
            .iter()
            .find(|(_, candidate)| *candidate == id)
            .map(|(command, _)| *command)
    }

    fn label(self) -> String {
        match self {
            Self::Show => t!("tray_show").to_string(),
            Self::Quit => t!("tray_quit").to_string(),
        }
    }
}

enum TrayEvent {
    Menu(String),
    #[cfg(windows)]
    Activate,
}

enum TrayState {
    Pending,
    Ready {
        _icon: TrayIcon,
        items: Vec<(TrayCommand, MenuItem)>,
    },
    Unavailable,
}

struct TrayService {
    state: TrayState,
}

impl Global for TrayService {}

type OpenWindowCallback = dyn Fn(&mut App) + Send + Sync;
struct OpenWindowHandler(Arc<OpenWindowCallback>);

impl Global for OpenWindowHandler {}

pub fn initially_hidden(launched_from_login: bool, start_in_tray: bool) -> bool {
    launched_from_login && start_in_tray
}

/// Whether the process should remain resident when the last window closes.
pub fn is_available(cx: &App) -> bool {
    cx.try_global::<TrayService>()
        .is_some_and(|service| !matches!(service.state, TrayState::Unavailable))
}

/// Register the window opener and native tray callbacks, decode the tray icon
/// on a background thread, and attach the `TrayIcon` on the GPUI main thread.
pub fn init(cx: &mut App, on_open_window: impl Fn(&mut App) + Send + Sync + 'static) {
    cx.set_global(OpenWindowHandler(Arc::new(on_open_window)));
    cx.set_global(TrayService {
        state: TrayState::Pending,
    });

    let (tx, mut rx) = mpsc::unbounded::<TrayEvent>();
    let menu_tx = tx.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        let _ = menu_tx.unbounded_send(TrayEvent::Menu(event.id.as_ref().to_owned()));
    })));
    #[cfg(windows)]
    {
        let click_tx = tx;
        TrayIconEvent::set_event_handler(Some(Arc::new(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = click_tx.unbounded_send(TrayEvent::Activate);
            }
        })));
    }
    #[cfg(not(windows))]
    let _ = tx;

    cx.spawn(async move |cx| {
        while let Ok(event) = rx.recv().await {
            cx.update(|cx| dispatch(event, cx));
        }
    })
    .detach();

    let bg = cx.background_executor().clone();
    cx.spawn(async move |cx| {
        let decoded = bg.spawn(async { decode_tray_icon_rgba(ICON_BYTES) }).await;
        cx.update(|cx| match decoded.and_then(attach) {
            Ok((icon, items)) => {
                cx.set_global(TrayService {
                    state: TrayState::Ready { _icon: icon, items },
                });
            }
            Err(err) => {
                eprintln!("tray icon unavailable: {err:#}");
                cx.set_global(TrayService {
                    state: TrayState::Unavailable,
                });
                // If started in tray without a window and no tray host is
                // available, open the window so the app is not stranded headless.
                if cx.windows().is_empty() {
                    show(cx);
                }
            }
        });
    })
    .detach();
}

/// Re-label the tray menu items after a language change.
pub fn refresh(cx: &App) {
    let Some(service) = cx.try_global::<TrayService>() else {
        return;
    };
    if let TrayState::Ready { items, .. } = &service.state {
        for (command, item) in items {
            item.set_text(command.label());
        }
    }
}

/// Show the existing main window, or recreate it if it was closed to the tray.
pub fn show(cx: &mut App) {
    #[cfg(target_os = "macos")]
    enter_regular();

    if let Some(handle) = cx.windows().into_iter().next() {
        let _ = handle.update(cx, |_, window, _| window.activate_window());
        cx.activate(true);
        return;
    }

    if let Some(handler) = cx
        .try_global::<OpenWindowHandler>()
        .map(|handler| Arc::clone(&handler.0))
    {
        handler(cx);
    }
    cx.activate(true);
}

/// Drop the Dock tile while no window is open, leaving the app in the menu bar only.
#[cfg(target_os = "macos")]
pub fn enter_accessory() {
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        objc2_app_kit::NSApplication::sharedApplication(mtm)
            .setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Accessory);
    }
}

#[cfg(target_os = "macos")]
fn enter_regular() {
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Regular);
        app.unhide(None);
    }
}

fn dispatch(event: TrayEvent, cx: &mut App) {
    match event {
        TrayEvent::Menu(id) => match TrayCommand::from_id(&id) {
            Some(TrayCommand::Show) => show(cx),
            Some(TrayCommand::Quit) => cx.quit(),
            None => {}
        },
        #[cfg(windows)]
        TrayEvent::Activate => show(cx),
    }
}

fn attach(decoded: (Vec<u8>, u32, u32)) -> Result<(TrayIcon, Vec<(TrayCommand, MenuItem)>)> {
    let menu = Menu::new();
    let mut items = Vec::with_capacity(TrayCommand::ITEMS.len());
    for (command, id) in TrayCommand::ITEMS {
        let item = MenuItem::with_id(id, command.label(), true, None);
        items.push((command, item.clone()));
        menu.append(&item).context("failed to build tray menu")?;
    }

    let (rgba, width, height) = decoded;
    let icon = Icon::from_rgba(rgba, width, height).context("invalid tray icon")?;
    let builder = TrayIconBuilder::new()
        .with_tooltip("SwitchHosts Lite")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(cfg!(not(windows)))
        .with_autosave_name("org.switchhostslite.tray");
    #[cfg(target_os = "macos")]
    let builder = builder.with_icon_templated(icon);
    #[cfg(not(target_os = "macos"))]
    let builder = builder.with_icon(icon);
    let tray = builder.build().context("failed to create tray icon")?;
    Ok((tray, items))
}

fn decode_tray_icon_rgba(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32)> {
    let image = image::load_from_memory(bytes).context("failed to decode tray icon PNG")?;
    let rgba = if image.width() == ICON_SIZE && image.height() == ICON_SIZE {
        image.to_rgba8()
    } else {
        image
            .resize_exact(ICON_SIZE, ICON_SIZE, image::imageops::FilterType::Lanczos3)
            .to_rgba8()
    };
    Ok((rgba.into_raw(), ICON_SIZE, ICON_SIZE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_login_launches_can_start_hidden() {
        assert!(!initially_hidden(false, false));
        assert!(!initially_hidden(false, true));
        assert!(!initially_hidden(true, false));
        assert!(initially_hidden(true, true));
    }

    #[test]
    fn tray_command_ids_round_trip() {
        for (command, id) in TrayCommand::ITEMS {
            assert_eq!(TrayCommand::from_id(id), Some(command));
        }
        assert_eq!(TrayCommand::from_id("unknown"), None);
    }

    #[test]
    fn tray_icon_decodes_at_native_size() {
        let (rgba, width, height) = decode_tray_icon_rgba(ICON_BYTES).unwrap();
        assert_eq!((width, height), (ICON_SIZE, ICON_SIZE));
        assert_eq!(rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0));
        assert!(Icon::from_rgba(rgba, width, height).is_ok());
    }
}
