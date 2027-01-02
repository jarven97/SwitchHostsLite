//! One app instance per user session. The gate runs before GPUI so a second
//! launch cannot load data, register another tray icon or start background work.

use std::io;

#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::fs::File;

#[cfg(windows)]
use windows_sys::Win32::Foundation::HANDLE;

pub struct InstanceGuard {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    _file: File,
    #[cfg(windows)]
    _handle: HANDLE,
}

/// Active single-instance IPC listener. Dropping it unregisters the platform
/// notification/socket/window cleanly.
pub struct WatchGuard {
    #[cfg(target_os = "macos")]
    _inner: Option<macos::WatchGuard>,
    #[cfg(target_os = "linux")]
    _inner: Option<linux::WatchGuard>,
    #[cfg(windows)]
    _inner: Option<windows::WatchGuard>,
}

pub fn acquire() -> io::Result<Option<InstanceGuard>> {
    #[cfg(target_os = "macos")]
    {
        macos::acquire()
    }
    #[cfg(target_os = "linux")]
    {
        linux::acquire()
    }
    #[cfg(windows)]
    {
        windows::acquire()
    }
}

/// Start listening for wake (`on_show`) and graceful-exit (`on_quit`) signals
/// from subsequent launches or installers. Must be called on the daemon's main
/// thread so platform message queues/run loops receive the events.
pub fn watch(
    on_show: impl Fn() + Send + Sync + 'static,
    on_quit: impl Fn() + Send + Sync + 'static,
) -> WatchGuard {
    #[cfg(target_os = "macos")]
    {
        let _ = on_quit;
        WatchGuard {
            _inner: macos::watch(Box::new(on_show)),
        }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = on_quit;
        WatchGuard {
            _inner: linux::watch(Box::new(on_show)),
        }
    }
    #[cfg(windows)]
    {
        WatchGuard {
            _inner: windows::watch(std::sync::Arc::new(on_show), std::sync::Arc::new(on_quit)),
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_char, c_void};
    use std::fs::{OpenOptions, TryLockError};
    use std::io;
    use std::os::unix::fs::OpenOptionsExt;
    use std::ptr;
    use std::time::Duration;

    use super::InstanceGuard;

    const LOCK_FILE: &str = "instance.lock";
    const READY_MARKER: &[u8] = b"ready\n";
    const SHOW_NOTIFICATION: &[u8] = b"org.switchhostslite.show\0";
    const WAKE_ATTEMPTS: u32 = 20;
    const WAKE_INTERVAL: Duration = Duration::from_millis(50);

    type CFNotificationCenterRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFNotificationCallback = unsafe extern "C" fn(
        CFNotificationCenterRef,
        *const c_void,
        CFStringRef,
        *const c_void,
        *const c_void,
    );

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFNotificationCenterGetDistributedCenter() -> CFNotificationCenterRef;
        fn CFNotificationCenterAddObserver(
            center: CFNotificationCenterRef,
            observer: *const c_void,
            callback: CFNotificationCallback,
            name: CFStringRef,
            object: *const c_void,
            suspension_behavior: isize,
        );
        fn CFNotificationCenterRemoveObserver(
            center: CFNotificationCenterRef,
            observer: *const c_void,
            name: CFStringRef,
            object: *const c_void,
        );
        fn CFNotificationCenterPostNotification(
            center: CFNotificationCenterRef,
            name: CFStringRef,
            object: *const c_void,
            user_info: *const c_void,
            deliver_immediately: u8,
        );
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            value: *const c_char,
            encoding: u32,
        ) -> CFStringRef;
        fn CFRelease(value: *const c_void);
    }

    struct Observer {
        on_show: Box<dyn Fn() + Send + Sync>,
    }

    pub(super) struct WatchGuard {
        center: CFNotificationCenterRef,
        observer: *mut Observer,
        name: CFStringRef,
    }

    impl Drop for WatchGuard {
        fn drop(&mut self) {
            // SAFETY: unregister before freeing the observer and notification
            // name; neither may be used by the notification center afterwards.
            unsafe {
                CFNotificationCenterRemoveObserver(
                    self.center,
                    self.observer.cast(),
                    self.name,
                    ptr::null(),
                );
                drop(Box::from_raw(self.observer));
                CFRelease(self.name);
            }
        }
    }

    pub(super) fn acquire() -> io::Result<Option<InstanceGuard>> {
        let dir = crate::store::data_dir();
        std::fs::create_dir_all(&dir)?;
        let lock_path = dir.join(LOCK_FILE);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)?;
        match file.try_lock() {
            Ok(()) => {
                // Clear any previous instance's ready marker before watch() runs.
                let _ = file.set_len(0);
                Ok(Some(InstanceGuard { _file: file }))
            }
            Err(TryLockError::WouldBlock) => {
                wake_existing(&lock_path);
                Ok(None)
            }
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    fn notification_name() -> Option<CFStringRef> {
        // SAFETY: the name is NUL-terminated and static, and the returned
        // Core Foundation string is released by the caller.
        let name = unsafe {
            CFStringCreateWithCString(ptr::null(), SHOW_NOTIFICATION.as_ptr().cast(), 0x0800_0100)
        };
        (!name.is_null()).then_some(name)
    }

    fn wake_existing(lock_path: &std::path::Path) {
        for _ in 0..WAKE_ATTEMPTS {
            if std::fs::read_to_string(lock_path).is_ok_and(|s| s.contains("ready")) {
                break;
            }
            std::thread::sleep(WAKE_INTERVAL);
        }
        let Some(name) = notification_name() else {
            return;
        };
        // SAFETY: the distributed center is process-wide and never released;
        // the notification name stays alive through the post.
        unsafe {
            let center = CFNotificationCenterGetDistributedCenter();
            CFNotificationCenterPostNotification(center, name, ptr::null(), ptr::null(), 1);
            CFRelease(name);
        }
    }

    pub(super) fn watch(on_show: Box<dyn Fn() + Send + Sync>) -> Option<WatchGuard> {
        let name = notification_name()?;
        // SAFETY: the distributed center is process-wide and never released.
        let center = unsafe { CFNotificationCenterGetDistributedCenter() };
        let observer = Box::into_raw(Box::new(Observer { on_show }));
        // SAFETY: the observer lives until WatchGuard::drop unregisters it, and
        // the name stays alive until after removal. DeliverImmediately is enum 4.
        unsafe {
            CFNotificationCenterAddObserver(
                center,
                observer.cast(),
                on_show_callback,
                name,
                ptr::null(),
                4,
            );
        }
        let _ = std::fs::write(crate::store::data_dir().join(LOCK_FILE), READY_MARKER);
        Some(WatchGuard {
            center,
            observer,
            name,
        })
    }

    unsafe extern "C" fn on_show_callback(
        _center: CFNotificationCenterRef,
        observer: *const c_void,
        _name: CFStringRef,
        _object: *const c_void,
        _user_info: *const c_void,
    ) {
        if observer.is_null() {
            return;
        }
        // SAFETY: WatchGuard keeps this allocation alive until it unregisters
        // the callback on drop.
        let observer = unsafe { &*(observer as *const Observer) };
        (observer.on_show)();
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::{OpenOptions, TryLockError};
    use std::io::{self, Write as _};
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::InstanceGuard;

    const LOCK_FILE: &str = "instance.lock";
    const SOCKET_FILE: &str = "instance.sock";
    const WAKE_ATTEMPTS: u32 = 20;
    const WAKE_INTERVAL: Duration = Duration::from_millis(50);

    pub(super) struct WatchGuard {
        stop: Arc<AtomicBool>,
        sock: PathBuf,
    }

    impl Drop for WatchGuard {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let _ = UnixStream::connect(&self.sock);
            let _ = std::fs::remove_file(&self.sock);
        }
    }

    fn socket_dir() -> PathBuf {
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
            && !runtime.is_empty()
        {
            return PathBuf::from(runtime).join("switch-hosts-lite");
        }
        crate::store::data_dir()
    }

    fn socket_path() -> PathBuf {
        socket_dir().join(SOCKET_FILE)
    }

    pub(super) fn acquire() -> io::Result<Option<InstanceGuard>> {
        let dir = crate::store::data_dir();
        std::fs::create_dir_all(&dir)?;
        let lock_path = dir.join(LOCK_FILE);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)?;
        match file.try_lock() {
            Ok(()) => {
                let _ = std::fs::remove_file(socket_path());
                Ok(Some(InstanceGuard { _file: file }))
            }
            Err(TryLockError::WouldBlock) => {
                wake_existing();
                Ok(None)
            }
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    fn wake_existing() {
        let sock = socket_path();
        for _ in 0..WAKE_ATTEMPTS {
            if let Ok(mut stream) = UnixStream::connect(&sock) {
                let _ = stream.write_all(b"show\n");
                return;
            }
            std::thread::sleep(WAKE_INTERVAL);
        }
    }

    pub(super) fn watch(on_show: Box<dyn Fn() + Send + Sync>) -> Option<WatchGuard> {
        let sock_dir = socket_dir();
        std::fs::create_dir_all(&sock_dir).ok()?;
        let _ = std::fs::set_permissions(&sock_dir, std::fs::Permissions::from_mode(0o700));
        let sock = sock_dir.join(SOCKET_FILE);
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).ok()?;
        let _ = std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if thread_stop.load(Ordering::Relaxed) {
                    break;
                }
                if stream.is_ok() {
                    on_show();
                }
            }
        });
        Some(WatchGuard { stop, sock })
    }
}

#[cfg(windows)]
mod windows {
    use std::cell::RefCell;
    use std::io;
    use std::ptr;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, SetLastError,
        WPARAM,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowExW, HWND_MESSAGE, PostMessageW,
        RegisterClassW, RegisterWindowMessageW, WNDCLASSW,
    };

    use super::InstanceGuard;
    use crate::windows::wide;

    const MUTEX: &str = "Local\\SwitchHostsLite.Instance";
    const CLASS: &str = "SwitchHostsLiteTray";
    const TITLE: &str = "SwitchHosts Lite Tray";
    const SHOW_MESSAGE: &str = "SwitchHostsLite_Show";
    /// The installer posts this to ask a running instance to quit gracefully.
    /// Keep the name in sync with scripts/windows/installer.nsi.
    const QUIT_MESSAGE: &str = "SwitchHostsLite_Quit";
    const WAKE_TIMEOUT: Duration = Duration::from_secs(5);
    const WAKE_INTERVAL: Duration = Duration::from_millis(50);

    type Callback = Arc<dyn Fn() + Send + Sync>;

    struct WatchState {
        on_show: Callback,
        on_quit: Callback,
        show_msg: u32,
        quit_msg: u32,
    }

    thread_local! {
        static STATE: RefCell<Option<WatchState>> = const { RefCell::new(None) };
        static IPC_HWND: RefCell<HWND> = const { RefCell::new(ptr::null_mut()) };
    }

    pub(super) struct WatchGuard;

    impl Drop for WatchGuard {
        fn drop(&mut self) {
            STATE.with(|s| *s.borrow_mut() = None);
            IPC_HWND.with(|h| {
                let hwnd = h.replace(ptr::null_mut());
                if !hwnd.is_null() {
                    // SAFETY: `hwnd` was created on this thread in `watch`.
                    unsafe { DestroyWindow(hwnd) };
                }
            });
        }
    }

    impl Drop for InstanceGuard {
        fn drop(&mut self) {
            // SAFETY: this process owns the mutex handle until the guard drops.
            unsafe {
                CloseHandle(self._handle);
            }
        }
    }

    pub(super) fn acquire() -> io::Result<Option<InstanceGuard>> {
        let name = wide(MUTEX);
        // SAFETY: the name is NUL-terminated and outlives the call; no security
        // attributes or initial ownership are needed.
        unsafe {
            SetLastError(0);
            let handle = CreateMutexW(ptr::null(), 0, name.as_ptr());
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                wake_existing();
                return Ok(None);
            }
            Ok(Some(InstanceGuard { _handle: handle }))
        }
    }

    fn wake_existing() {
        let class = wide(CLASS);
        let title = wide(TITLE);
        // SAFETY: the message name is NUL-terminated and outlives the call.
        let message = unsafe { RegisterWindowMessageW(wide(SHOW_MESSAGE).as_ptr()) };
        if message == 0 {
            return;
        }
        let deadline = Instant::now() + WAKE_TIMEOUT;
        loop {
            // SAFETY: both strings stay alive for the call, and the returned
            // handle is only passed back to PostMessageW.
            unsafe {
                let tray =
                    FindWindowExW(HWND_MESSAGE, ptr::null_mut(), class.as_ptr(), title.as_ptr());
                if !tray.is_null() {
                    PostMessageW(tray, message, 0, 0);
                    return;
                }
            }
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(WAKE_INTERVAL);
        }
    }

    pub(super) fn watch(on_show: Callback, on_quit: Callback) -> Option<WatchGuard> {
        let class = wide(CLASS);
        let title = wide(TITLE);
        // SAFETY: every wide string outlives the calls and WNDCLASSW is zeroed
        // before setting its fields.
        unsafe {
            let instance = GetModuleHandleW(ptr::null());
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(wndproc);
            wc.hInstance = instance;
            wc.lpszClassName = class.as_ptr();
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                instance,
                ptr::null(),
            );
            if hwnd.is_null() {
                return None;
            }
            let show_msg = RegisterWindowMessageW(wide(SHOW_MESSAGE).as_ptr());
            let quit_msg = RegisterWindowMessageW(wide(QUIT_MESSAGE).as_ptr());
            STATE.with(|s| {
                *s.borrow_mut() = Some(WatchState {
                    on_show,
                    on_quit,
                    show_msg,
                    quit_msg,
                });
            });
            IPC_HWND.with(|h| *h.borrow_mut() = hwnd);
        }
        Some(WatchGuard)
    }

    unsafe extern "system" fn wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let callback = STATE.with(|s| {
            let state = s.borrow();
            let state = state.as_ref()?;
            if msg != 0 && msg == state.show_msg {
                return Some(Arc::clone(&state.on_show));
            }
            if msg != 0 && msg == state.quit_msg {
                return Some(Arc::clone(&state.on_quit));
            }
            None
        });
        if let Some(callback) = callback {
            callback();
            return 0;
        }
        // SAFETY: unhandled messages go to the default window procedure.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}
