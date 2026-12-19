//! System hosts file reading, managed-block synthesis, atomic temp staging,
//! and platform-specific privileged writes.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(windows, test))]
mod windows;

use std::{
    fs::{self, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::Result;

use crate::i18n::{Localize as _, LocalizedError};

#[cfg(windows)]
pub use windows::{run_as_elevated_helper, run_elevated_process};

const START: &str = "# --- SWITCHHOSTS_LITE_CONTENT_START ---";
const END: &str = "# --- SWITCHHOSTS_LITE_CONTENT_END ---";

/// The system hosts file, resolved once.
#[cfg(windows)]
pub fn hosts_path() -> Result<&'static Path, LocalizedError> {
    static PATH: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        select_hosts_path(
            windows::database_dir(),
            |path| Path::new(path).is_file(),
            windows::windows_dir,
        )
        .map(PathBuf::from)
    })
    .as_deref()
    .ok_or_else(|| LocalizedError::new("err_hosts_path_unknown"))
}

#[cfg(not(windows))]
pub fn hosts_path() -> Result<&'static Path, LocalizedError> {
    Ok(Path::new("/etc/hosts"))
}

/// The hosts in the TCP/IP `DataBasePath` directory when that file exists,
/// as that is where Windows reads it from, else the one under the Windows
/// directory.
#[cfg(any(windows, test))]
fn select_hosts_path(
    database_dir: Option<String>,
    is_file: impl Fn(&str) -> bool,
    windows_dir: impl FnOnce() -> Option<String>,
) -> Option<String> {
    database_dir
        .filter(|dir| !dir.trim().is_empty())
        .map(|dir| join_windows(&dir, "hosts"))
        .filter(|path| is_file(path))
        .or_else(|| {
            windows_dir()
                .filter(|dir| !dir.trim().is_empty())
                .map(|dir| join_windows(&dir, r"System32\drivers\etc\hosts"))
        })
}

/// `rest` inside the Windows directory `dir`. A bare drive such as `D:`
/// gets its root, as `D:hosts` would be relative to the drive's current
/// directory.
#[cfg(any(windows, test))]
fn join_windows(dir: &str, rest: &str) -> String {
    if dir.ends_with(['\\', '/']) {
        format!("{dir}{rest}")
    } else {
        format!("{dir}\\{rest}")
    }
}

/// Text as handled inside the app: LF line ends and no byte order mark.
pub(crate) fn normalize(text: &str) -> String {
    text.strip_prefix('\u{feff}').unwrap_or(text).replace("\r\n", "\n")
}

/// `text` (LF line ends) with CRLF line ends when `crlf` is set.
fn with_line_endings(text: &str, crlf: bool) -> String {
    if crlf {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text.to_string()
    }
}

/// The bytes written to disk use the platform's line ends.
fn to_native(text: &str) -> String {
    with_line_endings(text, cfg!(windows))
}

#[cfg(target_family = "wasm")]
const VIRTUAL_HOSTS_KEY: &str = "shl_virtual_hosts_v1";

#[cfg(target_family = "wasm")]
const DEFAULT_VIRTUAL_HOSTS: &str = "##\n# Host Database (Virtual Web OS /etc/hosts)\n##\n127.0.0.1 localhost\n255.255.255.255 broadcasthost\n::1 localhost\n";

#[cfg(target_family = "wasm")]
std::thread_local! {
    static VIRTUAL_HOSTS: std::cell::RefCell<String> = std::cell::RefCell::new(load_virtual_hosts());
    static VIRTUAL_REV: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

#[cfg(target_family = "wasm")]
fn load_virtual_hosts() -> String {
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten())
        && let Ok(Some(saved)) = storage.get_item(VIRTUAL_HOSTS_KEY)
        && !saved.trim().is_empty()
    {
        return normalize(&saved);
    }
    DEFAULT_VIRTUAL_HOSTS.to_string()
}

#[cfg(target_family = "wasm")]
pub fn reset_virtual_hosts() {
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = storage.remove_item(VIRTUAL_HOSTS_KEY);
    }
    VIRTUAL_HOSTS.with(|h| *h.borrow_mut() = DEFAULT_VIRTUAL_HOSTS.to_string());
    VIRTUAL_REV.with(|r| r.set(r.get().wrapping_add(1)));
}

/// Modification time and length of a file, to notice changes without reading it.
#[cfg(not(target_family = "wasm"))]
pub type Stamp = (std::time::SystemTime, u64);

/// Monotonic revision counter for the virtual hosts buffer on WebAssembly.
#[cfg(target_family = "wasm")]
pub type Stamp = u64;

/// The current stamp of the system hosts, `None` when it cannot be read.
pub fn system_stamp() -> Option<Stamp> {
    #[cfg(not(target_family = "wasm"))]
    {
        let meta = fs::metadata(hosts_path().ok()?).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }
    #[cfg(target_family = "wasm")]
    {
        Some(VIRTUAL_REV.with(|r| r.get()))
    }
}

/// The system hosts for display. Unreadable or non UTF-8 parts are replaced.
pub fn read_system() -> String {
    #[cfg(not(target_family = "wasm"))]
    {
        hosts_path()
            .ok()
            .and_then(|path| fs::read(path).ok())
            .map(|bytes| normalize(&String::from_utf8_lossy(&bytes)))
            .unwrap_or_default()
    }
    #[cfg(target_family = "wasm")]
    {
        VIRTUAL_HOSTS.with(|h| h.borrow().clone())
    }
}

/// The system hosts as the base of a rewrite. Fails rather than returning
/// something that would drop the user's own entries.
fn read_current() -> Result<String> {
    #[cfg(not(target_family = "wasm"))]
    {
        match fs::read(hosts_path()?) {
            Ok(bytes) => String::from_utf8(bytes)
                .map(|text| normalize(&text))
                .map_err(|_| LocalizedError::new("err_hosts_not_utf8").into()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(err) => Err(err).localize("err_read_hosts"),
        }
    }
    #[cfg(target_family = "wasm")]
    {
        Ok(read_system())
    }
}

/// The system hosts with the block managed by this app removed. Lines after
/// a start marker without an end marker are kept, as they may be the user's.
fn strip_managed(text: &str) -> String {
    let mut out = Vec::new();
    // Index in `out` of the start marker of the open block.
    let mut block = None;
    for line in text.lines() {
        match (line.trim(), block) {
            (START, _) => {
                block = Some(out.len());
                out.push(line);
            }
            (END, Some(start)) => {
                out.truncate(start);
                block = None;
            }
            (END, None) => {}
            _ => out.push(line),
        }
    }
    out.join("\n").trim_end().to_string()
}

/// Keep the user's original hosts untouched and replace only our managed block.
pub fn build(system: &str, enabled: &str) -> String {
    let base = strip_managed(system);
    if enabled.trim().is_empty() {
        return format!("{base}\n");
    }
    format!("{base}\n\n{START}\n{}\n{END}\n", enabled.trim_end())
}

/// Apply the enabled items to the system hosts file and return the content
/// before and after the write.
pub fn apply(enabled: &str) -> Result<(String, String)> {
    let current = read_current()?;
    let next = build(&current, enabled);
    if next != current {
        write_raw(&next)?;
    }
    Ok((current, next))
}

/// Overwrite the system hosts file, asking for administrator privileges when
/// a direct write is not permitted.
pub fn write_raw(content: &str) -> Result<()> {
    #[cfg(target_family = "wasm")]
    {
        let normalized = normalize(content);
        VIRTUAL_HOSTS.with(|h| *h.borrow_mut() = normalized.clone());
        VIRTUAL_REV.with(|r| r.set(r.get().wrapping_add(1)));
        if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
            let _ = storage.set_item(VIRTUAL_HOSTS_KEY, &normalized);
        }
        Ok(())
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let content = to_native(content);
        match fs::write(hosts_path()?, &content) {
            Ok(()) => {
                #[cfg(windows)]
                windows::flush_dns();
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => macos::write_elevated(&content),
            #[cfg(windows)]
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => windows::write_elevated(&content),
            Err(err) if is_locked(&err) => Err(err).localize("err_hosts_locked"),
            Err(err) => Err(err).localize("err_write_hosts"),
        }
    }
}

/// Sharing or lock violation, as caused by antivirus software guarding the hosts on Windows.
fn is_locked(err: &io::Error) -> bool {
    cfg!(windows) && matches!(err.raw_os_error(), Some(32 | 33))
}

/// Whether the system hosts already reflects `enabled`.
pub fn is_applied(system: &str, enabled: &str) -> bool {
    build(system, enabled).trim_end() == system.trim_end()
}

/// Create a unique staging file with restrictive permissions (`create_new`),
/// avoiding predictable `/tmp` symlink or race attacks.
#[cfg(any(target_os = "macos", windows, test))]
pub(super) fn write_tmp(content: &str) -> Result<PathBuf> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    let dir = std::env::temp_dir();

    for _ in 0..16 {
        let nonce = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("switch-hosts-lite-{pid}-{nonce}.hosts"));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(content.as_bytes()) {
                    let _ = fs::remove_file(&path);
                    return Err(err).localize("err_write_temp");
                }
                return Ok(path);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err).localize("err_write_temp"),
        }
    }

    Err(io::Error::new(io::ErrorKind::AlreadyExists, "could not create unique temp file"))
        .localize("err_write_temp")
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{ELEVATED_WRITE_ARG, ElevatedArgs, elevated_args};

    #[test]
    fn build_replaces_managed_block() {
        let system = "127.0.0.1 localhost\n";
        let once = build(system, "1.1.1.1 a.test");
        assert!(once.contains(START) && once.contains("1.1.1.1 a.test"));

        let twice = build(&once, "2.2.2.2 b.test");
        assert!(!twice.contains("a.test"));
        assert_eq!(twice.matches(START).count(), 1);

        assert_eq!(build(&twice, ""), system);
    }

    #[test]
    fn unterminated_block_keeps_following_lines() {
        let system = format!("127.0.0.1 localhost\n{START}\n1.1.1.1 a.test\n10.0.0.1 mine\n");
        let next = build(&system, "2.2.2.2 b.test");
        assert!(next.contains("10.0.0.1 mine") && next.contains("2.2.2.2 b.test"));
        assert_eq!(build(&next, "3.3.3.3 c.test"), build(&system, "3.3.3.3 c.test"));
    }

    #[test]
    fn normalize_strips_bom_and_crlf() {
        assert_eq!(normalize("\u{feff}127.0.0.1 a\r\n::1 b\r\n"), "127.0.0.1 a\n::1 b\n");
        assert_eq!(normalize("1.1.1.1 a\n"), "1.1.1.1 a\n");
        assert_eq!(normalize("a\u{feff}b"), "a\u{feff}b");
    }

    #[test]
    fn line_endings_for_output() {
        assert_eq!(with_line_endings("a\nb\n", true), "a\r\nb\r\n");
        assert_eq!(with_line_endings("a\r\nb\n", true), "a\r\nb\r\n");
        assert_eq!(with_line_endings("a\nb\n", false), "a\nb\n");
        assert_eq!(to_native("a\n"), if cfg!(windows) { "a\r\n" } else { "a\n" });
    }

    #[test]
    fn managed_block_on_crlf_input() {
        let windows =
            format!("\u{feff}127.0.0.1 localhost\r\n\r\n{START}\r\n1.1.1.1 a.test\r\n{END}\r\n");
        let system = normalize(&windows);
        let next = build(&system, "2.2.2.2 b.test");
        assert_eq!(
            next,
            format!("127.0.0.1 localhost\n\n{START}\n2.2.2.2 b.test\n{END}\n")
        );
        assert!(is_applied(&normalize(&with_line_endings(&next, true)), "2.2.2.2 b.test"));
        assert_eq!(build(&windows, ""), "\u{feff}127.0.0.1 localhost\n");
        assert_eq!(
            with_line_endings(&build(&system, ""), true),
            "127.0.0.1 localhost\r\n"
        );
    }

    #[test]
    fn write_tmp_creates_unique_files() {
        let first = write_tmp("127.0.0.1 a.test\n").unwrap();
        let second = write_tmp("127.0.0.1 b.test\n").unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read_to_string(&first).unwrap(), "127.0.0.1 a.test\n");
        assert_eq!(fs::read_to_string(&second).unwrap(), "127.0.0.1 b.test\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&first).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = fs::remove_file(first);
        let _ = fs::remove_file(second);
    }

    #[test]
    fn elevated_args_only_accept_the_helper_flag_and_one_path() {
        let helper = |args: &[&str]| elevated_args(args.iter().copied());

        assert_eq!(helper(&["switch-hosts-lite.exe"]), ElevatedArgs::Normal);
        assert_eq!(helper(&["switch-hosts-lite.exe", "--other"]), ElevatedArgs::Normal);
        assert_eq!(helper(&["switch-hosts-lite.exe", "a", ELEVATED_WRITE_ARG]), ElevatedArgs::Normal);

        assert_eq!(helper(&["switch-hosts-lite.exe", ELEVATED_WRITE_ARG]), ElevatedArgs::Invalid);
        assert_eq!(
            helper(&["switch-hosts-lite.exe", ELEVATED_WRITE_ARG, "a", "b"]),
            ElevatedArgs::Invalid
        );

        assert_eq!(
            helper(&["switch-hosts-lite.exe", ELEVATED_WRITE_ARG, r"C:\Temp\x hosts"]),
            ElevatedArgs::Write(PathBuf::from(r"C:\Temp\x hosts"))
        );
    }

    #[test]
    fn windows_hosts_path_joins() {
        let hosts = r"System32\drivers\etc\hosts";
        assert_eq!(join_windows(r"D:\Windows", hosts), r"D:\Windows\System32\drivers\etc\hosts");
        assert_eq!(join_windows("D:", hosts), r"D:\System32\drivers\etc\hosts");
        assert_eq!(join_windows(r"D:\", hosts), r"D:\System32\drivers\etc\hosts");
        assert_eq!(
            join_windows(r"E:\Win\System32\drivers\etc", "hosts"),
            r"E:\Win\System32\drivers\etc\hosts"
        );
        assert_eq!(join_windows(r"\\srv\etc\", "hosts"), r"\\srv\etc\hosts");
    }

    #[test]
    fn windows_hosts_path_selection() {
        let etc = || Some(r"E:\Data\etc".to_string());
        let windows = || Some(r"D:\Windows".to_string());
        let from_windows = Some(r"D:\Windows\System32\drivers\etc\hosts".to_string());

        let exists = |path: &str| path == r"E:\Data\etc\hosts";
        assert_eq!(
            select_hosts_path(etc(), exists, || unreachable!()).as_deref(),
            Some(r"E:\Data\etc\hosts")
        );
        assert_eq!(select_hosts_path(etc(), |_| false, windows), from_windows);
        assert_eq!(select_hosts_path(None, |_| true, windows), from_windows);
        assert_eq!(select_hosts_path(Some(" ".into()), |_| true, windows), from_windows);
        assert_eq!(
            select_hosts_path(Some(String::new()), |_| true, || Some("D:".into())).as_deref(),
            Some(r"D:\System32\drivers\etc\hosts")
        );
        assert_eq!(select_hosts_path(etc(), |_| false, || None), None);
        assert_eq!(select_hosts_path(None, |_| true, || Some(String::new())), None);
    }
}
