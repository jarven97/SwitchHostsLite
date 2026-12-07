//! Windows `Shell_NotifyIconW` tray icon and message-only window.

use std::cell::RefCell;

use gpui_kit::{App, AsyncApp, ForegroundExecutor, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rust_i18n::t;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, GetCursorPos,
    HICON, HWND_MESSAGE, IDI_APPLICATION, IsIconic, IsWindowVisible, LoadIconW, MF_STRING,
    RegisterClassW, RegisterWindowMessageW, SW_HIDE, SW_RESTORE, SW_SHOW, SetForegroundWindow,
    ShowWindow, TPM_RETURNCMD, TrackPopupMenu, WM_APP, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
};

use super::next_hidden_after_toggle;
use crate::windows::wide;

/// The tray callback message; `lParam`'s low word carries the mouse event.
const WM_TRAY: u32 = WM_APP + 1;
/// The installer posts this to ask a running instance to quit gracefully.
/// Keep the name in sync with scripts/windows/installer.nsi.
const QUIT_MESSAGE: &str = "SwitchHostsLite_Quit";
/// The icon resource embedded by assets/app.rc.
const ICON_RESOURCE: usize = 1;

struct State {
    main: HWND,
    app: AsyncApp,
    executor: ForegroundExecutor,
    quit_msg: u32,
    show_msg: u32,
    taskbar_msg: u32,
    icon: HICON,
}

/// A copy of the state taken before acting, so the RefCell is never held
/// across `TrackPopupMenu`'s nested message loop.
struct Ctx {
    main: HWND,
    app: AsyncApp,
    executor: ForegroundExecutor,
}

enum Action {
    Toggle(HWND, Ctx),
    Menu(HWND, Ctx),
    Show(Ctx),
    Quit(Ctx),
    ReaddIcon(HWND, HICON),
    Ignore,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static TRAY: RefCell<HWND> = const { RefCell::new(std::ptr::null_mut()) };
}

pub fn init(window: &Window, cx: &mut App) {
    let Some(main) = main_hwnd(window) else {
        return;
    };
    let class = wide(crate::singleton::CLASS);
    let title = wide(crate::singleton::TITLE);
    // SAFETY: every wide string outlives the calls, the window class and
    // NOTIFYICONDATAW are zeroed before their named fields are set, and
    // the icon handle stays alive for the process (loaded from the exe).
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        // A second instance reuses the registered class.
        RegisterClassW(&wc);
        let tray = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if tray.is_null() {
            return;
        }
        let quit_msg = RegisterWindowMessageW(wide(QUIT_MESSAGE).as_ptr());
        let show_msg = RegisterWindowMessageW(wide(crate::singleton::SHOW_MESSAGE).as_ptr());
        let taskbar_msg = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        let icon = LoadIconW(instance, ICON_RESOURCE as *const u16);
        let icon = if icon.is_null() {
            LoadIconW(std::ptr::null_mut(), IDI_APPLICATION)
        } else {
            icon
        };
        // Keep the message-only tray window even if NIM_ADD fails (e.g. during
        // early shell startup), so singleton Show/Quit and TaskbarCreated still work.
        let _ = add_icon(tray, icon);
        STATE.with(|s| {
            *s.borrow_mut() = Some(State {
                main,
                app: cx.to_async(),
                executor: cx.foreground_executor().clone(),
                quit_msg,
                show_msg,
                taskbar_msg,
                icon,
            });
        });
        TRAY.with(|t| *t.borrow_mut() = tray);
    }
    cx.on_app_quit(|_| {
        remove_icon();
        async {}
    })
    .detach();
}

unsafe fn add_icon(tray: HWND, icon: HICON) -> bool {
    // SAFETY: tray and icon are valid handles owned by this process.
    unsafe {
        let mut data: NOTIFYICONDATAW = std::mem::zeroed();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = tray;
        data.uID = 1;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = WM_TRAY;
        data.hIcon = icon;
        let tip = wide("SwitchHosts Lite");
        data.szTip[..tip.len()].copy_from_slice(&tip);
        Shell_NotifyIconW(NIM_ADD, &data) != 0
    }
}

pub fn hide(window: &Window) {
    if let Some(main) = main_hwnd(window) {
        // SAFETY: the handle belongs to this process's main window.
        unsafe { ShowWindow(main, SW_HIDE) };
    }
}

fn main_hwnd(window: &Window) -> Option<HWND> {
    // The inherent Window::window_handle (gpui's own id) shadows the trait.
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return None;
    };
    Some(win32.hwnd.get() as HWND)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let action = STATE.with(|s| {
        let state = s.borrow();
        let state = state.as_ref()?;
        if msg == WM_TRAY {
            return Some(match lparam as u32 & 0xffff {
                WM_LBUTTONUP => Action::Toggle(state.main, state.ctx()),
                WM_RBUTTONUP => Action::Menu(hwnd, state.ctx()),
                _ => Action::Ignore,
            });
        }
        if msg != 0 && msg == state.taskbar_msg {
            return Some(Action::ReaddIcon(hwnd, state.icon));
        }
        if msg != 0 && msg == state.show_msg {
            return Some(Action::Show(state.ctx()));
        }
        (msg != 0 && msg == state.quit_msg).then(|| Action::Quit(state.ctx()))
    });
    match action {
        Some(Action::Toggle(main, ctx)) => toggle(main, &ctx),
        Some(Action::Menu(tray, ctx)) => show_menu(tray, &ctx),
        Some(Action::Show(ctx)) => {
            set_hidden_async(&ctx, false);
            show_main(ctx.main);
        }
        Some(Action::Quit(ctx)) => quit(&ctx),
        Some(Action::ReaddIcon(tray, icon)) => {
            // SAFETY: tray and icon remain live for the process lifetime.
            let _ = unsafe { add_icon(tray, icon) };
        }
        Some(Action::Ignore) => {}
        // SAFETY: unhandled messages go to the default procedure.
        None => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    0
}

impl State {
    fn ctx(&self) -> Ctx {
        Ctx {
            main: self.main,
            app: self.app.clone(),
            executor: self.executor.clone(),
        }
    }
}

fn set_hidden_async(ctx: &Ctx, hidden: bool) {
    let app = ctx.app.clone();
    ctx.executor
        .spawn(async move {
            app.update(|cx| crate::tray::set_hidden(cx, hidden));
        })
        .detach();
}

fn toggle(main: HWND, ctx: &Ctx) {
    // SAFETY: the handle belongs to this process's main window.
    let hidden = unsafe { IsWindowVisible(main) == 0 || IsIconic(main) != 0 };
    set_hidden_async(ctx, next_hidden_after_toggle(hidden));
    // SAFETY: the handle belongs to this process's main window.
    unsafe {
        if hidden {
            show_main(main);
        } else {
            ShowWindow(main, SW_HIDE);
        }
    }
}

fn show_main(main: HWND) {
    // SAFETY: the handle belongs to this process's main window.
    unsafe {
        ShowWindow(main, if IsIconic(main) != 0 { SW_RESTORE } else { SW_SHOW });
        SetForegroundWindow(main);
    }
}

fn show_menu(tray: HWND, ctx: &Ctx) {
    let mut point = POINT { x: 0, y: 0 };
    let show = wide(&t!("tray_show"));
    let quit_label = wide(&t!("tray_quit"));
    // SAFETY: the menu lives until DestroyMenu, the labels outlive the
    // calls, and the cursor position is read before the menu opens.
    unsafe {
        GetCursorPos(&mut point);
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        AppendMenuW(menu, MF_STRING, 1, show.as_ptr());
        AppendMenuW(menu, MF_STRING, 2, quit_label.as_ptr());
        // Without this the menu does not dismiss on a click outside it.
        SetForegroundWindow(tray);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD, point.x, point.y, 0, tray, std::ptr::null());
        DestroyMenu(menu);
        match cmd {
            1 => {
                set_hidden_async(ctx, false);
                show_main(ctx.main);
            }
            2 => quit(ctx),
            _ => {}
        }
    }
}

fn quit(ctx: &Ctx) {
    let app = ctx.app.clone();
    ctx.executor
        .spawn(async move {
            app.update(|cx| cx.quit());
        })
        .detach();
}

fn remove_icon() {
    TRAY.with(|t| {
        let tray = *t.borrow();
        if tray.is_null() {
            return;
        }
        // SAFETY: the data names the icon added in init.
        unsafe {
            let mut data: NOTIFYICONDATAW = std::mem::zeroed();
            data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = tray;
            data.uID = 1;
            Shell_NotifyIconW(NIM_DELETE, &data);
        }
    });
}
