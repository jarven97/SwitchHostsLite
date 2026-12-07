//! Image-only Windows file picker (`GetOpenFileNameW`).

use std::path::PathBuf;

use rust_i18n::t;
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

use super::wide;

/// Windows caps `lpstrFile` at `MAX_PATH` for this dialog.
const MAX_PATH: usize = 260;

/// Ask for an image file, returning its path. Blocks on a worker thread, so the
/// caller awaits a channel instead of the UI event loop.
pub fn prompt_for_image(prompt: &str) -> impl Future<Output = Option<PathBuf>> + use<> {
    let (sender, receiver) = futures_channel::oneshot::channel();
    let title = wide(prompt);
    std::thread::spawn(move || {
        let picked = open_panel(&title);
        let _ = sender.send(picked);
    });
    async move { receiver.await.ok().flatten() }
}

fn open_panel(title: &[u16]) -> Option<PathBuf> {
    // Double-NUL terminated, as the API expects.
    let filter: Vec<u16> = format!(
        "{} (*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif)\0*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif\0{} (*.*)\0*.*\0\0",
        t!("picker_images"),
        t!("picker_all_files"),
    )
    .encode_utf16()
    .collect();
    let mut buffer = [0u16; MAX_PATH];

    // SAFETY: every pointer handed to the dialog outlives the call, and the
    // buffer is writable for the size it is announced with.
    unsafe {
        // The shell's dialogs want an apartment; a second initialisation on
        // this thread simply fails and is ignored.
        let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut dialog: OPENFILENAMEW = std::mem::zeroed();
        dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        dialog.hwndOwner = GetForegroundWindow();
        dialog.lpstrFilter = filter.as_ptr();
        dialog.lpstrFile = buffer.as_mut_ptr();
        dialog.nMaxFile = buffer.len() as u32;
        dialog.lpstrTitle = title.as_ptr();
        dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
        let accepted = GetOpenFileNameW(&mut dialog) != 0;
        if com >= 0 {
            CoUninitialize();
        }
        if !accepted {
            return None;
        }
    }

    let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
    let path = String::from_utf16_lossy(&buffer[..length]);
    (!path.is_empty()).then(|| PathBuf::from(path))
}
