//! Cross-platform system tray host and minimal native event loop for the
//! lightweight tray daemon process.
//!
//! The daemon never initializes GPUI or any GPU context; it only runs a
//! platform-native loop to serve `tray-icon` menus and single-instance wake
//! signals while spawning `--ui` on demand.

use std::sync::Arc;

use anyhow::{Context as _, Result};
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
pub enum TrayCommand {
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

pub fn initially_hidden(launched_from_login: bool, start_in_tray: bool) -> bool {
    launched_from_login && start_in_tray
}

/// Active native system tray icon and localized menu items.
pub struct TrayHost {
    _icon: TrayIcon,
    items: Vec<(TrayCommand, MenuItem)>,
}

impl TrayHost {
    /// Register tray event handlers, decode the embedded icon, and attach the
    /// status icon on the current (main) thread.
    pub fn new(on_command: impl Fn(TrayCommand) + Send + Sync + 'static) -> Result<Self> {
        let on_command: Arc<dyn Fn(TrayCommand) + Send + Sync> = Arc::new(on_command);
        let menu_cb = Arc::clone(&on_command);
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if let Some(command) = TrayCommand::from_id(event.id.as_ref()) {
                menu_cb(command);
            }
        })));
        #[cfg(windows)]
        {
            let click_cb = on_command;
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    click_cb(TrayCommand::Show);
                }
            }));
        }

        let decoded = decode_tray_icon_rgba(ICON_BYTES)?;
        let (icon, items) = attach(decoded)?;
        Ok(Self { _icon: icon, items })
    }

    /// Re-label the tray menu items after a language change.
    pub fn refresh(&self) {
        for (command, item) in &self.items {
            item.set_text(command.label());
        }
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

enum LoopMsg<E> {
    User(E),
    Quit,
}

/// Thread-safe handle for waking the daemon's main event loop.
pub struct EventLoopProxy<E: Send + 'static> {
    inner: event_loop::ProxyInner<E>,
}

impl<E: Send + 'static> Clone for EventLoopProxy<E> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<E: Send + 'static> EventLoopProxy<E> {
    pub fn send(&self, event: E) {
        self.inner.send(LoopMsg::User(event));
    }

    pub fn quit(&self) {
        self.inner.send(LoopMsg::Quit);
    }
}

/// Runs a minimal native event loop on the main thread until
/// [`EventLoopProxy::quit`] is called.
///
/// `setup` runs on the main thread once the loop is initialized, so callers can
/// attach `TrayHost` and `singleton::watch` on the main thread. `on_reopen` is
/// invoked on macOS when the user clicks the `.app` bundle again in Finder or
/// Spotlight while the daemon is resident in the menu bar.
pub fn run_event_loop<E, S>(
    on_reopen: impl Fn(&EventLoopProxy<E>) + Send + Sync + 'static,
    setup: impl FnOnce(EventLoopProxy<E>) -> S,
    handler: impl FnMut(&mut S, E, &EventLoopProxy<E>),
) where
    E: Send + 'static,
{
    event_loop::run(on_reopen, setup, handler);
}

#[cfg(target_os = "macos")]
mod event_loop {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::mpsc;

    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSEvent,
        NSEventModifierFlags, NSEventType,
    };
    use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint};

    use super::{EventLoopProxy, LoopMsg};

    type CFRunLoopRef = *const c_void;
    type CFRunLoopSourceRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFIndex = isize;

    #[repr(C)]
    struct CFRunLoopSourceContext {
        version: CFIndex,
        info: *mut c_void,
        retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
        release: Option<unsafe extern "C" fn(*const c_void)>,
        copy_description: Option<unsafe extern "C" fn(*const c_void) -> CFStringRef>,
        equal: Option<unsafe extern "C" fn(*const c_void, *const c_void) -> u8>,
        hash: Option<unsafe extern "C" fn(*const c_void) -> usize>,
        schedule: Option<unsafe extern "C" fn(*mut c_void, CFRunLoopRef, CFStringRef)>,
        cancel: Option<unsafe extern "C" fn(*mut c_void, CFRunLoopRef, CFStringRef)>,
        perform: Option<unsafe extern "C" fn(*mut c_void)>,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopCommonModes: CFStringRef;
        fn CFRunLoopGetMain() -> CFRunLoopRef;
        fn CFRunLoopSourceCreate(
            allocator: *const c_void,
            order: CFIndex,
            context: *mut CFRunLoopSourceContext,
        ) -> CFRunLoopSourceRef;
        fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
        fn CFRunLoopRemoveSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
        fn CFRunLoopSourceInvalidate(source: CFRunLoopSourceRef);
        fn CFRunLoopSourceSignal(source: CFRunLoopSourceRef);
        fn CFRunLoopWakeUp(rl: CFRunLoopRef);
        fn CFRelease(cf: *const c_void);
    }

    pub(super) struct ProxyInner<E: Send + 'static> {
        tx: mpsc::Sender<LoopMsg<E>>,
        run_loop: usize,
        source: usize,
    }

    impl<E: Send + 'static> Clone for ProxyInner<E> {
        fn clone(&self) -> Self {
            Self {
                tx: self.tx.clone(),
                run_loop: self.run_loop,
                source: self.source,
            }
        }
    }

    impl<E: Send + 'static> ProxyInner<E> {
        pub(super) fn send(&self, msg: LoopMsg<E>) {
            let _ = self.tx.send(msg);
            // SAFETY: `CFRunLoopSourceSignal` and `CFRunLoopWakeUp` are
            // thread-safe and valid while the run loop owns `source`.
            unsafe {
                CFRunLoopSourceSignal(self.source as CFRunLoopSourceRef);
                CFRunLoopWakeUp(self.run_loop as CFRunLoopRef);
            }
        }
    }

    struct DelegateIvars {
        on_reopen: Box<dyn Fn()>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = DelegateIvars]
        struct DaemonAppDelegate;

        unsafe impl NSObjectProtocol for DaemonAppDelegate {}

        unsafe impl NSApplicationDelegate for DaemonAppDelegate {
            #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
            fn application_should_handle_reopen(
                &self,
                _sender: &NSApplication,
                _has_visible_windows: bool,
            ) -> bool {
                (self.ivars().on_reopen)();
                false
            }
        }
    );

    impl DaemonAppDelegate {
        fn new(mtm: MainThreadMarker, on_reopen: Box<dyn Fn()>) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(DelegateIvars { on_reopen });
            // SAFETY: `NSObject`'s `init` initializes the superclass cleanly.
            unsafe { msg_send![super(this), init] }
        }
    }

    struct DispatchContext<E: Send + 'static, S, H> {
        rx: mpsc::Receiver<LoopMsg<E>>,
        proxy: EventLoopProxy<E>,
        state: RefCell<S>,
        handler: RefCell<H>,
    }

    unsafe extern "C" fn perform_events<E, S, H>(info: *mut c_void)
    where
        E: Send + 'static,
        H: FnMut(&mut S, E, &EventLoopProxy<E>),
    {
        if info.is_null() {
            return;
        }
        // SAFETY: `info` points to `DispatchContext` pinned on the stack of `run`
        // for the entire lifetime of the run loop source.
        let ctx = unsafe { &*(info as *const DispatchContext<E, S, H>) };
        while let Ok(msg) = ctx.rx.try_recv() {
            match msg {
                LoopMsg::User(event) => {
                    let mut state = ctx.state.borrow_mut();
                    let mut handler = ctx.handler.borrow_mut();
                    handler(&mut state, event, &ctx.proxy);
                }
                LoopMsg::Quit => {
                    if let Some(mtm) = MainThreadMarker::new() {
                        let app = NSApplication::sharedApplication(mtm);
                        app.stop(None);
                        // `NSApplication::stop:` only takes effect after the next
                        // event is dequeued, so post a no-op application event.
                        if let Some(dummy) =
                            NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                                NSEventType::ApplicationDefined,
                                NSPoint::new(0.0, 0.0),
                                NSEventModifierFlags::empty(),
                                0.0,
                                0,
                                None,
                                0,
                                0,
                                0,
                            )
                        {
                            app.postEvent_atStart(&dummy, true);
                        }
                    }
                    return;
                }
            }
        }
    }

    pub(super) fn run<E, S, H>(
        on_reopen: impl Fn(&EventLoopProxy<E>) + Send + Sync + 'static,
        setup: impl FnOnce(EventLoopProxy<E>) -> S,
        handler: H,
    ) where
        E: Send + 'static,
        H: FnMut(&mut S, E, &EventLoopProxy<E>),
    {
        let mtm = MainThreadMarker::new().expect("daemon event loop must run on the main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let (tx, rx) = mpsc::channel::<LoopMsg<E>>();
        // SAFETY: `CFRunLoopGetMain()` returns the process's main run loop.
        let main_rl = unsafe { CFRunLoopGetMain() };

        let slot: *mut RefCell<Option<DispatchContext<E, S, H>>> =
            Box::into_raw(Box::new(RefCell::new(None)));

        unsafe extern "C" fn perform_from_slot<E, S, H>(info: *mut c_void)
        where
            E: Send + 'static,
            H: FnMut(&mut S, E, &EventLoopProxy<E>),
        {
            if info.is_null() {
                return;
            }
            // SAFETY: `slot` stays alive until after `CFRunLoopRemoveSource`
            // and `CFRunLoopSourceInvalidate` below.
            let cell = unsafe { &*(info as *const RefCell<Option<DispatchContext<E, S, H>>>) };
            let borrow = cell.borrow();
            if let Some(ctx) = borrow.as_ref() {
                unsafe {
                    perform_events::<E, S, H>(
                        (ctx as *const DispatchContext<E, S, H>) as *mut c_void,
                    )
                };
            }
        }

        let mut source_ctx = CFRunLoopSourceContext {
            version: 0,
            info: slot.cast(),
            retain: None,
            release: None,
            copy_description: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(perform_from_slot::<E, S, H>),
        };

        // SAFETY: `source_ctx` is initialized for version 0 and `main_rl` is valid.
        let source = unsafe { CFRunLoopSourceCreate(ptr::null(), 0, &mut source_ctx) };
        assert!(!source.is_null(), "failed to create CFRunLoopSource");
        unsafe {
            CFRunLoopAddSource(main_rl, source, kCFRunLoopCommonModes);
        }

        let proxy = EventLoopProxy {
            inner: ProxyInner {
                tx,
                run_loop: main_rl as usize,
                source: source as usize,
            },
        };

        let reopen_proxy = proxy.clone();
        let delegate = DaemonAppDelegate::new(
            mtm,
            Box::new(move || {
                on_reopen(&reopen_proxy);
            }),
        );
        app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

        let state = setup(proxy.clone());
        // SAFETY: `slot` is valid and unaliased before `app.run()` starts.
        unsafe {
            *(*slot).borrow_mut() = Some(DispatchContext {
                rx,
                proxy,
                state: RefCell::new(state),
                handler: RefCell::new(handler),
            });
            // Signal once in case `setup` queued initial events (e.g. `Show`).
            CFRunLoopSourceSignal(source);
            CFRunLoopWakeUp(main_rl);
        }

        app.run();

        app.setDelegate(None);
        // SAFETY: remove and invalidate the source before freeing `slot`.
        unsafe {
            CFRunLoopRemoveSource(main_rl, source, kCFRunLoopCommonModes);
            CFRunLoopSourceInvalidate(source);
            CFRelease(source);
            drop(Box::from_raw(slot));
        }
    }
}

#[cfg(windows)]
mod event_loop {
    use std::ptr;
    use std::sync::mpsc;

    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        HWND_MESSAGE, MSG, PostMessageW, RegisterClassW, TranslateMessage, WM_APP, WNDCLASSW,
    };

    use super::{EventLoopProxy, LoopMsg};
    use crate::windows::wide;

    const CLASS: &str = "SwitchHostsLiteDaemonLoop";
    const WM_WAKE: u32 = WM_APP + 1;

    pub(super) struct ProxyInner<E: Send + 'static> {
        tx: mpsc::Sender<LoopMsg<E>>,
        hwnd: isize,
    }

    impl<E: Send + 'static> Clone for ProxyInner<E> {
        fn clone(&self) -> Self {
            Self {
                tx: self.tx.clone(),
                hwnd: self.hwnd,
            }
        }
    }

    impl<E: Send + 'static> ProxyInner<E> {
        pub(super) fn send(&self, msg: LoopMsg<E>) {
            let _ = self.tx.send(msg);
            if self.hwnd != 0 {
                // SAFETY: `PostMessageW` is thread-safe and ignores stale HWNDs.
                unsafe {
                    PostMessageW(self.hwnd as HWND, WM_WAKE, 0, 0);
                }
            }
        }
    }

    struct LoopWindowGuard(HWND);

    impl Drop for LoopWindowGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: created on this thread in `run`.
                unsafe {
                    DestroyWindow(self.0);
                }
            }
        }
    }

    pub(super) fn run<E, S>(
        _on_reopen: impl Fn(&EventLoopProxy<E>) + Send + Sync + 'static,
        setup: impl FnOnce(EventLoopProxy<E>) -> S,
        mut handler: impl FnMut(&mut S, E, &EventLoopProxy<E>),
    ) where
        E: Send + 'static,
    {
        let class = wide(CLASS);
        // SAFETY: wide string outlives the calls and `WNDCLASSW` is zeroed.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(ptr::null());
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(DefWindowProcW);
            wc.hInstance = instance;
            wc.lpszClassName = class.as_ptr();
            RegisterClassW(&wc);
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                instance,
                ptr::null(),
            )
        };
        let _window_guard = LoopWindowGuard(hwnd);

        let (tx, rx) = mpsc::channel::<LoopMsg<E>>();
        let proxy = EventLoopProxy {
            inner: ProxyInner {
                tx,
                hwnd: hwnd as isize,
            },
        };
        let mut state = setup(proxy.clone());

        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            while let Ok(item) = rx.try_recv() {
                match item {
                    LoopMsg::User(event) => handler(&mut state, event, &proxy),
                    LoopMsg::Quit => return,
                }
            }
            // SAFETY: standard Win32 message loop on the main thread.
            let ret = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
            if ret <= 0 {
                break;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod event_loop {
    use std::sync::mpsc;

    use super::{EventLoopProxy, LoopMsg};

    pub(super) struct ProxyInner<E: Send + 'static> {
        tx: mpsc::Sender<LoopMsg<E>>,
    }

    impl<E: Send + 'static> Clone for ProxyInner<E> {
        fn clone(&self) -> Self {
            Self {
                tx: self.tx.clone(),
            }
        }
    }

    impl<E: Send + 'static> ProxyInner<E> {
        pub(super) fn send(&self, msg: LoopMsg<E>) {
            let _ = self.tx.send(msg);
        }
    }

    pub(super) fn run<E, S>(
        _on_reopen: impl Fn(&EventLoopProxy<E>) + Send + Sync + 'static,
        setup: impl FnOnce(EventLoopProxy<E>) -> S,
        mut handler: impl FnMut(&mut S, E, &EventLoopProxy<E>),
    ) where
        E: Send + 'static,
    {
        let (tx, rx) = mpsc::channel::<LoopMsg<E>>();
        let proxy = EventLoopProxy {
            inner: ProxyInner { tx },
        };
        let mut state = setup(proxy.clone());
        while let Ok(item) = rx.recv() {
            match item {
                LoopMsg::User(event) => handler(&mut state, event, &proxy),
                LoopMsg::Quit => break,
            }
        }
    }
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
