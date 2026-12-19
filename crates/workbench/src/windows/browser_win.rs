//! Windows browser window discovery, taskbar icon/AppID hand-off, graceful
//! closing, and process exit synchronization.

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_LOCK_VIOLATION, ERROR_MORE_DATA, ERROR_SHARING_VIOLATION, GENERIC_WRITE,
    GetLastError, HWND, INVALID_HANDLE_VALUE, LPARAM, PROPERTYKEY, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, GetFullPathNameW, GetLongPathNameW, OPEN_EXISTING,
};
use windows_sys::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::RestartManager::{
    CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources, RmStartSession,
};
use windows_sys::Win32::System::Threading::{
    INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows_sys::Win32::System::Variant::VT_LPWSTR;
use windows_sys::Win32::UI::Shell::PropertiesSystem::SHGetPropertyStoreForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, EnumWindows, FindWindowExW, FindWindowW, GetClassNameW,
    GetWindowThreadProcessId, HWND_MESSAGE, ICON_BIG, ICON_SMALL, IsWindowVisible, PostMessageW,
    SMTO_ABORTIFHUNG, SMTO_NORMAL, SendMessageTimeoutW, WM_CLOSE, WM_SETICON,
};
use windows_sys::core::{BOOL, GUID, HRESULT, PCWSTR};

use super::{wide, wide_os};

/// How long the window-icon hand-off keeps polling before giving up.
const RETRY: Duration = Duration::from_millis(400);
const RETRIES: u32 = 30;
/// Stabilization passes after the first window appears so Chromium/Edge frames
/// that reset their own icon/AppID during startup retain ours.
const STABILIZE_DELAYS: [Duration; 2] = [
    Duration::from_millis(600),
    Duration::from_millis(1600),
];

const IID_I_PROPERTY_STORE: GUID = GUID::from_u128(0x886d8eeb_8cf2_4446_8d02_cdba1dbdcf99);
const FMTID_APP_USER_MODEL: GUID = GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3);
const PKEY_APP_USER_MODEL_RELAUNCH_ICON_RESOURCE: PROPERTYKEY = PROPERTYKEY {
    fmtid: FMTID_APP_USER_MODEL,
    pid: 3,
};
const PKEY_APP_USER_MODEL_RELAUNCH_DISPLAY_NAME_RESOURCE: PROPERTYKEY = PROPERTYKEY {
    fmtid: FMTID_APP_USER_MODEL,
    pid: 4,
};
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: FMTID_APP_USER_MODEL,
    pid: 5,
};

#[repr(C)]
struct IPropertyStoreVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
    get_at: unsafe extern "system" fn(*mut c_void, u32, *mut PROPERTYKEY) -> HRESULT,
    get_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut PROPVARIANT) -> HRESULT,
    set_value:
        unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *const PROPVARIANT) -> HRESULT,
    commit: unsafe extern "system" fn(*mut c_void) -> HRESULT,
}

#[repr(C)]
struct IPropertyStore {
    vtbl: *const IPropertyStoreVtbl,
}

fn strip_trailing_sep(path: &str) -> &str {
    let mut trimmed = path;
    while trimmed.ends_with(['\\', '/']) {
        // Keep drive roots like `C:\` or `\` intact.
        let bytes = trimmed.as_bytes();
        if bytes.len() == 1 || (bytes.len() == 3 && bytes[1] == b':') {
            break;
        }
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    trimmed
}

fn relaunch_icon_resource(ico_path: &Path) -> String {
    format!("{},0", ico_path.display())
}

fn full_path_w(input: &[u16]) -> Option<Vec<u16>> {
    let mut buf = vec![0u16; 512];
    // SAFETY: input is NUL-terminated and buf is writable for buf.len().
    let len = unsafe { GetFullPathNameW(input.as_ptr(), buf.len() as u32, buf.as_mut_ptr(), std::ptr::null_mut()) };
    if len == 0 {
        return None;
    }
    if (len as usize) < buf.len() {
        buf.truncate(len as usize + 1);
        return Some(buf);
    }
    buf.resize(len as usize + 1, 0);
    // SAFETY: resized buffer accommodates full length + NUL.
    let len2 = unsafe { GetFullPathNameW(input.as_ptr(), buf.len() as u32, buf.as_mut_ptr(), std::ptr::null_mut()) };
    (len2 > 0 && (len2 as usize) < buf.len()).then(|| {
        buf.truncate(len2 as usize + 1);
        buf
    })
}

fn long_path_w(input: &[u16]) -> Option<OsString> {
    let mut buf = vec![0u16; 512];
    // SAFETY: input is NUL-terminated and buf is writable for buf.len().
    let len = unsafe { GetLongPathNameW(input.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        return None;
    }
    if (len as usize) < buf.len() {
        return Some(OsString::from_wide(&buf[..len as usize]));
    }
    buf.resize(len as usize + 1, 0);
    // SAFETY: resized buffer accommodates full length + NUL.
    let len2 = unsafe { GetLongPathNameW(input.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    (len2 > 0 && (len2 as usize) < buf.len())
        .then(|| OsString::from_wide(&buf[..len2 as usize]))
}

/// Expand any 8.3 short components (such as `%TEMP%` paths) into long paths,
/// normalizing the longest existing ancestor even if the leaf does not exist yet.
fn normalize_win_path(path: &Path) -> PathBuf {
    let full = full_path_w(&wide_os(path.as_os_str()))
        .map(|w| {
            let len = w.iter().position(|u| *u == 0).unwrap_or(w.len());
            PathBuf::from(OsString::from_wide(&w[..len]))
        })
        .unwrap_or_else(|| path.to_path_buf());

    let full_w = wide_os(full.as_os_str());
    let resolved = if let Some(long) = long_path_w(&full_w) {
        PathBuf::from(long)
    } else {
        let mut cursor = full.as_path();
        let mut tail: Vec<OsString> = Vec::new();
        let mut base = None;
        while let Some(name) = cursor.file_name() {
            tail.push(name.to_os_string());
            let Some(parent) = cursor.parent() else {
                break;
            };
            let parent_w = wide_os(parent.as_os_str());
            if let Some(long) = long_path_w(&parent_w) {
                base = Some(PathBuf::from(long));
                break;
            }
            cursor = parent;
        }
        match base {
            Some(mut out) => {
                for comp in tail.into_iter().rev() {
                    out.push(comp);
                }
                out
            }
            None => full,
        }
    };
    let text = resolved.to_string_lossy();
    PathBuf::from(strip_trailing_sep(&text))
}

fn push_unique_title(titles: &mut Vec<OsString>, path: &Path) {
    let s = path.to_string_lossy();
    let stripped = OsString::from(strip_trailing_sep(&s));
    if !stripped.is_empty() && !titles.iter().any(|existing| existing == &stripped) {
        titles.push(stripped);
    }
}

fn probe_singleton_windows(titles: &[OsString]) -> Option<u32> {
    let classes: [Option<&str>; 3] = [
        Some("Chrome_MessageWindow"),
        Some("Chrome_WidgetWin_0"),
        None,
    ];
    for title in titles {
        let title_w = wide_os(title.as_os_str());
        for class in classes {
            let class_w = class.map(wide);
            let class_ptr = class_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
            // SAFETY: pointers are NUL-terminated UTF-16 buffers outliving the call.
            unsafe {
                let mut window =
                    FindWindowExW(HWND_MESSAGE, std::ptr::null_mut(), class_ptr, title_w.as_ptr());
                if window.is_null() && class.is_some() {
                    window = FindWindowW(class_ptr, title_w.as_ptr());
                }
                if !window.is_null() {
                    let mut pid = 0u32;
                    GetWindowThreadProcessId(window, &mut pid);
                    if pid != 0 {
                        return Some(pid);
                    }
                }
            }
        }
    }
    None
}

fn is_browser_app_name(name: &[u16]) -> bool {
    let len = name.iter().position(|u| *u == 0).unwrap_or(name.len());
    let lower = String::from_utf16_lossy(&name[..len]).to_lowercase();
    lower.contains("edge") || lower.contains("chrome") || lower.contains("browser")
}

/// Whether `path` exists and is currently held open by another process without
/// write sharing (Chromium's `lockfile` / `SingletonLock`). Stale lock files
/// left after a crash can be opened exclusively and return `false` in
/// microseconds without triggering a system-wide Restart Manager handle scan.
fn is_file_locked(path: &Path) -> bool {
    let path_w = wide_os(path.as_os_str());
    // SAFETY: `path_w` is NUL-terminated and outlives `CreateFileW`.
    unsafe {
        let handle = CreateFileW(
            path_w.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        if handle != INVALID_HANDLE_VALUE {
            CloseHandle(handle);
            return false;
        }
        matches!(GetLastError(), ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
    }
}

fn lockfile_candidates(user_data_dir: &Path) -> [PathBuf; 2] {
    [
        user_data_dir.join("lockfile"),
        user_data_dir.join("SingletonLock"),
    ]
}

fn is_lockfile_locked(user_data_dir: &Path) -> bool {
    lockfile_candidates(user_data_dir)
        .iter()
        .any(|path| is_file_locked(path))
}

fn singleton_titles(user_data_dir: &Path) -> (PathBuf, Vec<OsString>) {
    let normalized = normalize_win_path(user_data_dir);
    let mut titles = Vec::with_capacity(2);
    push_unique_title(&mut titles, &normalized);
    push_unique_title(&mut titles, user_data_dir);
    (normalized, titles)
}

/// Fast liveness check for a Chromium/Edge `user_data_dir` without invoking
/// Restart Manager.
pub fn is_singleton_running(user_data_dir: &Path) -> bool {
    let (normalized, titles) = singleton_titles(user_data_dir);
    probe_singleton_windows(&titles).is_some() || is_lockfile_locked(&normalized)
}

/// Query Windows Restart Manager for the live PID locking Chromium/Edge's
/// `lockfile` or `SingletonLock`. Only runs when the file is actively locked,
/// so stale lock files never trigger a system-wide handle scan.
fn lockfile_owner_pid(user_data_dir: &Path) -> Option<u32> {
    let candidates = lockfile_candidates(user_data_dir);
    let existing: Vec<Vec<u16>> = candidates
        .iter()
        .filter(|path| is_file_locked(path))
        .map(|path| wide_os(path.as_os_str()))
        .collect();
    if existing.is_empty() {
        return None;
    }
    let ptrs: Vec<PCWSTR> = existing.iter().map(|w| w.as_ptr()).collect();

    let mut session = 0u32;
    let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
    // SAFETY: buffers are properly sized for the Restart Manager session APIs.
    unsafe {
        if RmStartSession(&mut session, 0, key.as_mut_ptr()) != 0 {
            return None;
        }
        let mut result = None;
        if RmRegisterResources(
            session,
            ptrs.len() as u32,
            ptrs.as_ptr(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
        ) == 0
        {
            let mut needed = 0u32;
            let mut count = 8u32;
            let mut procs: Vec<RM_PROCESS_INFO> = vec![std::mem::zeroed(); count as usize];
            let mut reasons = 0u32;
            for _ in 0..4 {
                let err = RmGetList(
                    session,
                    &mut needed,
                    &mut count,
                    procs.as_mut_ptr(),
                    &mut reasons,
                );
                if err == ERROR_MORE_DATA {
                    count = needed;
                    procs.resize_with(count as usize, || std::mem::zeroed());
                    continue;
                }
                if err == 0 {
                    let slice = &procs[..(count as usize).min(procs.len())];
                    result = slice
                        .iter()
                        .find(|p| p.Process.dwProcessId != 0 && is_browser_app_name(&p.strAppName))
                        .or_else(|| slice.iter().find(|p| p.Process.dwProcessId != 0))
                        .map(|p| p.Process.dwProcessId);
                }
                break;
            }
        }
        let _ = RmEndSession(session);
        result
    }
}

/// The pid of the Chromium/Edge instance owning `user_data_dir`, probing
/// normalized singleton message windows and falling back to lockfile ownership.
pub fn singleton_pid(user_data_dir: &Path) -> Option<u32> {
    let (normalized, titles) = singleton_titles(user_data_dir);
    probe_singleton_windows(&titles).or_else(|| lockfile_owner_pid(&normalized))
}

/// Try to give the launched browser its custom taskbar/AppID properties and
/// window icon, running on a worker thread with stabilization passes so Edge
/// and Chrome startup updates don't overwrite them.
pub fn hand_off_window_icon(
    initial_pid: u32,
    user_data_dir: Option<PathBuf>,
    tile_png: Option<PathBuf>,
    tile_ico: &Path,
    profile_id: &str,
    profile_name: &str,
) {
    let tile_ico = tile_ico.to_path_buf();
    let app_id = wide(&format!("SwitchHostsLite.Browser.{profile_id}"));
    let relaunch_icon = tile_ico
        .exists()
        .then(|| wide(&relaunch_icon_resource(&tile_ico)));
    let relaunch_name = (!profile_name.trim().is_empty()).then(|| wide(profile_name));
    let normalized_udd = user_data_dir.as_deref().map(singleton_titles);

    std::thread::spawn(move || {
        // SAFETY: STA is balanced with CoUninitialize before exiting this thread.
        let com = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        let mut icon: *mut c_void = std::ptr::null_mut();
        let mut any_applied = false;
        let mut current_pid = initial_pid;

        let apply_pass = |icon: &mut *mut c_void, current_pid: &mut u32| -> bool {
            if icon.is_null()
                && let Some(png_path) = tile_png.as_deref()
                && let Ok(png) = std::fs::read(png_path)
            {
                // SAFETY: PNG bytes outlive CreateIconFromResourceEx.
                *icon = unsafe {
                    CreateIconFromResourceEx(png.as_ptr(), png.len() as u32, 1, 0x0003_0000, 0, 0, 0)
                };
            }
            if let Some((norm, titles)) = normalized_udd.as_ref() {
                if let Some(pid) = probe_singleton_windows(titles) {
                    *current_pid = pid;
                } else if wait_for_exit(*current_pid, Duration::ZERO)
                    && let Some(pid) = lockfile_owner_pid(norm)
                {
                    *current_pid = pid;
                }
            }
            let mut target = Target {
                pid: *current_pid,
                icon: *icon,
                app_id: &app_id,
                relaunch_icon: relaunch_icon.as_deref(),
                relaunch_name: relaunch_name.as_deref(),
                updated: 0,
            };
            // SAFETY: target outlives EnumWindows.
            unsafe {
                EnumWindows(Some(apply_window_mark), &mut target as *mut Target as LPARAM);
            }
            target.updated > 0
        };

        for _ in 0..RETRIES {
            if apply_pass(&mut icon, &mut current_pid) {
                any_applied = true;
                break;
            }
            std::thread::sleep(RETRY);
        }

        if any_applied {
            for delay in STABILIZE_DELAYS {
                std::thread::sleep(delay);
                let live = !wait_for_exit(current_pid, Duration::ZERO)
                    || normalized_udd.as_ref().is_some_and(|(norm, titles)| {
                        probe_singleton_windows(titles).is_some() || is_lockfile_locked(norm)
                    });
                if !live {
                    break;
                }
                let _ = apply_pass(&mut icon, &mut current_pid);
            }
        }

        if !icon.is_null() && !any_applied {
            // SAFETY: icon belongs to this thread and was never attached to a window.
            unsafe {
                DestroyIcon(icon);
            }
        }
        if com >= 0 {
            // SAFETY: paired with successful CoInitializeEx on this thread.
            unsafe {
                CoUninitialize();
            }
        }
    });
}

struct Target<'a> {
    pid: u32,
    icon: *mut c_void,
    app_id: &'a [u16],
    relaunch_icon: Option<&'a [u16]>,
    relaunch_name: Option<&'a [u16]>,
    updated: usize,
}

unsafe fn set_prop_wstr(
    store: &IPropertyStore,
    key: &PROPERTYKEY,
    value: &[u16],
) {
    // SAFETY: stack PROPVARIANT with VT_LPWSTR borrows `value` only across SetValue.
    unsafe {
        let mut pv: PROPVARIANT = std::mem::zeroed();
        pv.Anonymous.Anonymous.vt = VT_LPWSTR;
        pv.Anonymous.Anonymous.Anonymous.pwszVal = value.as_ptr() as *mut u16;
        let _ = ((*store.vtbl).set_value)(store as *const IPropertyStore as *mut c_void, key, &pv);
    }
}

unsafe fn apply_window_properties(
    window: HWND,
    app_id: &[u16],
    relaunch_icon: Option<&[u16]>,
    relaunch_name: Option<&[u16]>,
) {
    let mut store_ptr: *mut c_void = std::ptr::null_mut();
    // SAFETY: SHGetPropertyStoreForWindow returns an owned IPropertyStore on success.
    unsafe {
        if SHGetPropertyStoreForWindow(window, &IID_I_PROPERTY_STORE, &mut store_ptr) < 0
            || store_ptr.is_null()
        {
            return;
        }
        let store = &*(store_ptr as *const IPropertyStore);
        set_prop_wstr(store, &PKEY_APP_USER_MODEL_ID, app_id);
        if let Some(icon_res) = relaunch_icon {
            set_prop_wstr(store, &PKEY_APP_USER_MODEL_RELAUNCH_ICON_RESOURCE, icon_res);
        }
        if let Some(name) = relaunch_name {
            set_prop_wstr(
                store,
                &PKEY_APP_USER_MODEL_RELAUNCH_DISPLAY_NAME_RESOURCE,
                name,
            );
        }
        let _ = ((*store.vtbl).commit)(store_ptr);
        let _ = ((*store.vtbl).release)(store_ptr);
    }
}

/// `EnumWindows` callback: mark every visible `Chrome_WidgetWin*` window of `pid`.
unsafe extern "system" fn apply_window_mark(window: HWND, lparam: LPARAM) -> BOOL {
    let target = unsafe { &mut *(lparam as *mut Target<'_>) };
    let mut pid = 0u32;
    // SAFETY: read-only window inspection followed by property store + WM_SETICON.
    unsafe {
        GetWindowThreadProcessId(window, &mut pid);
        if pid != target.pid || IsWindowVisible(window) == 0 {
            return 1;
        }
        let mut class = [0u16; 64];
        let length = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32);
        if length <= 0 {
            return 1;
        }
        if !String::from_utf16_lossy(&class[..length as usize]).starts_with("Chrome_WidgetWin") {
            return 1;
        }
        apply_window_properties(
            window,
            target.app_id,
            target.relaunch_icon,
            target.relaunch_name,
        );
        if !target.icon.is_null() {
            let mut result = 0usize;
            SendMessageTimeoutW(
                window,
                WM_SETICON,
                ICON_BIG as usize,
                target.icon as isize,
                SMTO_ABORTIFHUNG | SMTO_NORMAL,
                250,
                &mut result,
            );
            SendMessageTimeoutW(
                window,
                WM_SETICON,
                ICON_SMALL as usize,
                target.icon as isize,
                SMTO_ABORTIFHUNG | SMTO_NORMAL,
                250,
                &mut result,
            );
        }
    }
    target.updated += 1;
    // Continue enumerating so secondary browser windows also receive the mark.
    1
}

/// Ask the process's browser windows to close, so Chrome/Edge shuts down
/// gracefully and flushes `Preferences` (the exit read-back depends on it).
pub fn close_browser_windows(pid: u32) -> usize {
    let mut target = CloseTarget { pid, closed: 0 };
    // SAFETY: the enumeration context lives until `EnumWindows` returns.
    unsafe {
        EnumWindows(Some(close_window), &mut target as *mut CloseTarget as LPARAM);
    }
    target.closed
}

struct CloseTarget {
    pid: u32,
    closed: usize,
}

unsafe extern "system" fn close_window(window: HWND, lparam: LPARAM) -> BOOL {
    let target = unsafe { &mut *(lparam as *mut CloseTarget) };
    let mut pid = 0u32;
    // SAFETY: both calls only read the window and write the locals above.
    unsafe {
        GetWindowThreadProcessId(window, &mut pid);
        if pid != target.pid || IsWindowVisible(window) == 0 {
            return 1;
        }
        let mut class = [0u16; 64];
        let length = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32);
        if length <= 0 {
            return 1;
        }
        if !String::from_utf16_lossy(&class[..length as usize]).starts_with("Chrome_WidgetWin") {
            return 1;
        }
        PostMessageW(window, WM_CLOSE, 0, 0);
    }
    target.closed += 1;
    1
}

/// Wait up to `timeout` for the process to exit, reporting whether it did.
pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    // SAFETY: the handle is opened for this pid, waited on once, then closed.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let waited = WaitForSingleObject(handle, timeout.as_millis() as u32);
        CloseHandle(handle);
        waited == WAIT_OBJECT_0
    }
}

/// Block until `pid` exits (used when following a relaunched browser PID).
pub fn wait_for_exit_forever(pid: u32) {
    // SAFETY: synchronize-only handle waited until signalled and closed.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return;
        }
        let _ = WaitForSingleObject(handle, INFINITE);
        CloseHandle(handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_trailing_sep_keeps_drive_roots() {
        assert_eq!(strip_trailing_sep(r"C:\Users\test\"), r"C:\Users\test");
        assert_eq!(strip_trailing_sep(r"C:\Users\test///"), r"C:\Users\test");
        assert_eq!(strip_trailing_sep(r"C:\"), r"C:\");
        assert_eq!(strip_trailing_sep(r"\"), r"\");
    }

    #[test]
    fn relaunch_icon_resource_appends_icon_index_zero() {
        let path = Path::new(r"C:\Users\test\profile-tiles\p1.ico");
        assert_eq!(
            relaunch_icon_resource(path),
            r"C:\Users\test\profile-tiles\p1.ico,0"
        );
    }

    #[test]
    fn is_lockfile_locked_handles_missing_stale_and_active_locks() {
        use std::os::windows::fs::OpenOptionsExt as _;

        let dir = std::env::temp_dir().join(format!("shl-lockfile-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!is_lockfile_locked(&dir));

        std::fs::create_dir_all(&dir).unwrap();
        let lock = dir.join("lockfile");
        std::fs::write(&lock, b"").unwrap();
        assert!(!is_lockfile_locked(&dir));

        let held = std::fs::OpenOptions::new()
            .write(true)
            .share_mode(1)
            .open(&lock)
            .unwrap();
        assert!(is_lockfile_locked(&dir));
        drop(held);
        assert!(!is_lockfile_locked(&dir));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
