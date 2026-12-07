//! The system tray icon and close-to-tray behaviour: closing the window hides
//! the app and, on macOS, drops its Dock tile so it stays in the menu bar only,
//! and only cmd-Q or the tray's Quit entry ends the process. The tray menu is
//! deliberately small: show the window, quit.
//!
//! Menu actions run on the main thread but outside any gpui callback, so they
//! reach the app through a foreground task holding an `AsyncApp` instead of a
//! direct borrow, which would panic while a callback is on the stack.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use gpui_kit::{App, Global, Window};

pub struct HiddenState(pub bool);

impl Global for HiddenState {}

pub fn set_hidden(cx: &mut App, hidden: bool) {
    if cx.try_global::<HiddenState>().map(|state| state.0) != Some(hidden) {
        cx.set_global(HiddenState(hidden));
    }
}

pub fn is_hidden(cx: &App) -> bool {
    cx.try_global::<HiddenState>().is_some_and(|state| state.0)
}

pub(crate) fn initially_hidden(launched_from_login: bool, start_in_tray: bool) -> bool {
    launched_from_login && start_in_tray
}

#[cfg(any(windows, test))]
pub(crate) fn next_hidden_after_toggle(currently_hidden: bool) -> bool {
    !currently_hidden
}

pub fn init(window: &Window, cx: &mut App) {
    let _ = window;
    set_hidden(
        cx,
        initially_hidden(
            crate::autostart::launched_from_login(),
            crate::settings::Settings::global(cx).start_in_tray,
        ),
    );
    #[cfg(target_os = "macos")]
    macos::init(cx);
    #[cfg(windows)]
    windows::init(window, cx);
}

/// Bring the hidden app back as a normal Dock app, from the tray's Show entry
/// (and a Dock-icon click, which only applies when hiding left the icon up).
#[cfg(target_os = "macos")]
pub fn show(cx: &mut App) {
    set_hidden(cx, false);
    macos::show(cx);
}

/// Drop the Dock tile at startup, for a login launch that opens no window.
#[cfg(target_os = "macos")]
pub fn enter_accessory() {
    macos::enter_accessory();
}

/// The `on_window_should_close` body: hide instead of closing.
pub fn hide(window: &Window, cx: &mut App) {
    set_hidden(cx, true);
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        cx.hide();
        macos::enter_accessory();
    }
    #[cfg(windows)]
    {
        let _ = cx;
        windows::hide(window);
    }
}

#[cfg(test)]
mod tests {
    use super::{initially_hidden, next_hidden_after_toggle};

    #[test]
    fn only_login_launches_can_start_hidden() {
        assert!(!initially_hidden(false, false));
        assert!(!initially_hidden(false, true));
        assert!(!initially_hidden(true, false));
        assert!(initially_hidden(true, true));
    }

    #[test]
    fn toggle_flips_hidden_state() {
        assert!(!next_hidden_after_toggle(true));
        assert!(next_hidden_after_toggle(false));
    }
}
