//! Windows platform glue: wide string / command helpers, an image-only file
//! picker, singleton resolution, window icon/taskbar hand-off, and exit waits.

mod browser_win;
mod picker;

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::process::CommandExt as _;
use std::process::Command;

use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub use browser_win::{
    close_browser_windows, hand_off_window_icon, is_singleton_running, singleton_pid,
    wait_for_exit, wait_for_exit_forever,
};
pub use picker::prompt_for_image;

/// Encode a UTF-8 string as NUL-terminated UTF-16 for Win32 `*W` APIs.
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Encode an `OsStr` as NUL-terminated UTF-16 for Win32 `*W` APIs.
pub(crate) fn wide_os(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

/// Build a `Command` that does not flash a console window when spawned from a
/// GUI subsystem process.
pub(crate) fn hidden_command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}
