use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::Result;

use crate::i18n::{Localize as _, LocalizedError};

#[cfg(target_os = "windows")]
const PACKAGE_BINARY: &str = "switch-hosts-lite.exe";

#[cfg_attr(not(windows), allow(dead_code))]
fn run(command: &mut Command, key: &'static str) -> Result<()> {
    let program = command.get_program().to_string_lossy().into_owned();
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|err| LocalizedError::new(key).detail(format!("{program}: {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = format!("{program}: {} {}", output.status, stderr.trim());
        return Err(LocalizedError::new(key).detail(detail).into());
    }
    Ok(())
}

/// Whether files can be created in `dir`.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".switch-hosts-lite-write-test-{}", std::process::id()));
    let writable = fs::File::create(&probe).is_ok();
    let _ = fs::remove_file(&probe);
    writable
}

/// The first entry in `dir`, or one level below it, matching `pred`.
#[cfg_attr(not(windows), allow(dead_code))]
fn find_entry(dir: &Path, pred: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let entries: Vec<PathBuf> = fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    if let Some(found) = entries.iter().find(|p| pred(p)) {
        return Some(found.clone());
    }
    entries
        .iter()
        .filter(|p| p.is_dir())
        .find_map(|sub| fs::read_dir(sub).ok()?.flatten().map(|e| e.path()).find(|p| pred(p)))
}

/// `path` with `suffix` appended to its file name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// Put `new` in place of the binary `exe`, which may be running. On Windows
/// the running exe cannot be overwritten but can be renamed out of the way.
#[cfg_attr(not(windows), allow(dead_code))]
fn replace_binary(new: &Path, exe: &Path) -> Result<()> {
    let staged = with_suffix(exe, ".new");
    let _ = fs::remove_file(&staged);
    fs::copy(new, &staged).localize("err_update_install")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).localize("err_update_install")?;
    }
    #[cfg(windows)]
    {
        let old = with_suffix(exe, ".old");
        let _ = fs::remove_file(&old);
        if let Err(err) = fs::rename(exe, &old) {
            let _ = fs::remove_file(&staged);
            return Err(err).localize("err_update_install");
        }
        if let Err(err) = fs::rename(&staged, exe) {
            let _ = fs::rename(&old, exe);
            let _ = fs::remove_file(&staged);
            return Err(err).localize("err_update_install");
        }
    }
    #[cfg(not(windows))]
    if let Err(err) = fs::rename(&staged, exe) {
        let _ = fs::remove_file(&staged);
        return Err(err).localize("err_update_install");
    }
    Ok(())
}

/// Remove what a previous update left next to the binary.
pub(super) fn remove_leftovers() {
    if let Ok(exe) = std::env::current_exe() {
        for suffix in [".old", ".new"] {
            let _ = fs::remove_file(with_suffix(&exe, suffix));
        }
    }
}

/// Install the downloaded archive over the running app and return the
/// command that starts the new version.
#[cfg(target_os = "windows")]
pub(super) fn install(
    archive: &Path,
    work: &Path,
    _version: &str,
    expected_sha256: &str,
    expected_size: u64,
) -> Result<Command> {
    super::download::verify_file(archive, expected_size, expected_sha256)?;
    let exe = std::env::current_exe().localize("err_update_install")?;
    if archive.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe")) {
        return install_from_setup(archive, work, &exe, expected_sha256, expected_size);
    }
    let dir = exe.parent().ok_or_else(|| LocalizedError::new("err_update_install"))?;
    if !is_writable(dir) {
        return Err(LocalizedError::new("err_update_not_writable").arg("dir", dir.display()).into());
    }
    let staging = work.join("extract");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).localize("err_update_extract")?;
    extract(archive, &staging)?;
    let is_binary = |p: &Path| p.is_file() && p.file_name().is_some_and(|n| n == PACKAGE_BINARY);
    let new = find_entry(&staging, &is_binary).ok_or_else(|| LocalizedError::new("err_update_invalid_package"))?;
    replace_binary(&new, &exe)?;
    let _ = fs::remove_dir_all(work);
    Ok(start_command(&exe))
}

/// Argument that marks the detached helper started by `install_from_setup`:
/// `--install-update <setup> <exe> <pid> <sha256> <size>`.
#[cfg(any(windows, test))]
const UPDATE_INSTALL_ARG: &str = "--install-update";

/// The command line of the update helper, besides the program itself.
#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
enum InstallerArgs {
    /// An ordinary launch.
    Normal,
    /// The helper was started with a malformed command line.
    Invalid,
    /// Install `setup` once process `pid` has exited, after verifying SHA-256 and size, then start `exe`.
    Install {
        setup: PathBuf,
        exe: PathBuf,
        pid: u32,
        sha256: String,
        size: u64,
    },
}

/// Only exactly the flag and its five values count, so an ordinary launch
/// never installs an update.
#[cfg(any(windows, test))]
fn installer_args<I, S>(args: I) -> InstallerArgs
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    let args: Vec<std::ffi::OsString> = args.into_iter().map(Into::into).collect();
    if args
        .get(1)
        .is_none_or(|arg| arg.as_os_str() != std::ffi::OsStr::new(UPDATE_INSTALL_ARG))
    {
        return InstallerArgs::Normal;
    }
    match args.as_slice() {
        [_, _, setup, exe, pid, sha256, size] => {
            let (Some(pid), Some(sha256), Some(size)) = (
                pid.to_str().and_then(|v| v.parse::<u32>().ok()),
                sha256.to_str(),
                size.to_str().and_then(|v| v.parse::<u64>().ok()),
            ) else {
                return InstallerArgs::Invalid;
            };
            if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) || size == 0 {
                return InstallerArgs::Invalid;
            }
            InstallerArgs::Install {
                setup: PathBuf::from(setup),
                exe: PathBuf::from(exe),
                pid,
                sha256: sha256.to_string(),
                size,
            }
        }
        _ => InstallerArgs::Invalid,
    }
}

/// A copy of this executable that installs `setup` after the app exits. The
/// installed exe cannot be overwritten while it runs, so the helper must not
/// be the installed image; it waits for `pid` to exit first.
#[cfg(target_os = "windows")]
fn install_from_setup(
    setup: &Path,
    work: &Path,
    exe: &Path,
    sha256: &str,
    size: u64,
) -> Result<Command> {
    let helper = work.join("switch-hosts-lite-update-helper.exe");
    let _ = fs::remove_file(&helper);
    fs::copy(exe, &helper).localize("err_update_install")?;
    let mut command = start_command(&helper);
    command
        .arg(UPDATE_INSTALL_ARG)
        .arg(setup)
        .arg(exe)
        .arg(std::process::id().to_string())
        .arg(sha256)
        .arg(size.to_string());
    Ok(command)
}

/// When this process is the update helper started by `install_from_setup`, wait
/// for the app to exit, re-verify the installer's SHA-256 and size, run it
/// elevated, and start the app again. An ordinary launch returns immediately.
#[cfg(target_os = "windows")]
pub fn run_update_installer_helper() {
    match installer_args(std::env::args_os()) {
        InstallerArgs::Normal => {}
        InstallerArgs::Invalid => {
            eprintln!("update helper: expected {UPDATE_INSTALL_ARG} <setup> <exe> <pid> <sha256> <size>");
            std::process::exit(1);
        }
        InstallerArgs::Install {
            setup,
            exe,
            pid,
            sha256,
            size,
        } => {
            let Ok(helper) = std::env::current_exe().and_then(fs::canonicalize) else {
                std::process::exit(1);
            };
            let Ok(setup) = fs::canonicalize(&setup) else {
                std::process::exit(1);
            };
            let Ok(exe) = fs::canonicalize(&exe) else {
                std::process::exit(1);
            };
            if helper.file_name().is_none_or(|n| n != "switch-hosts-lite-update-helper.exe")
                || helper.parent() != setup.parent()
                || setup.extension().is_none_or(|e| !e.eq_ignore_ascii_case("exe"))
                || !exe.is_file()
                || exe.extension().is_none_or(|e| !e.eq_ignore_ascii_case("exe"))
            {
                eprintln!("update helper: invalid helper, setup, or executable path");
                std::process::exit(1);
            }
            wait_for_exit(pid);
            if let Err(err) = super::download::verify_file(&setup, size, &sha256) {
                eprintln!("update helper: verification failed: {err:#}");
                let _ = fs::remove_file(&setup);
                std::process::exit(1);
            }
            let installed = crate::hosts::run_elevated_process(
                &setup,
                std::ffi::OsStr::new("/S"),
                "err_update_install",
            );
            if let Err(err) = &installed {
                eprintln!("update helper: {err:#}");
            }
            let _ = fs::remove_file(&setup);
            if let Err(err) = start_command(&exe).spawn() {
                eprintln!("update helper: restart failed: {err}");
            }
            std::process::exit(if installed.is_ok() { 0 } else { 1 });
        }
    }
}

/// Wait until `pid` exits. A process that is already gone, or that cannot be
/// opened, is treated as exited.
#[cfg(target_os = "windows")]
fn wait_for_exit(pid: u32) {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !process.is_null() {
            WaitForSingleObject(process, INFINITE);
            CloseHandle(process);
        }
    }
}

#[cfg(target_os = "windows")]
fn hidden_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// Unzip with the bsdtar that ships with Windows 10+, else PowerShell.
#[cfg(target_os = "windows")]
fn extract(archive: &Path, dest: &Path) -> Result<()> {
    let tar = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32").join("tar.exe"))
        .filter(|tar| tar.is_file());
    if let Some(tar) = tar
        && run(hidden_command(tar).arg("-xf").arg(archive).arg("-C").arg(dest), "err_update_extract").is_ok()
    {
        return Ok(());
    }
    let quote = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', "''"));
    let script = format!(
        "Expand-Archive -LiteralPath {} -DestinationPath {} -Force",
        quote(archive),
        quote(dest)
    );
    run(
        hidden_command("powershell").args(["-NoProfile", "-NonInteractive", "-Command", script.as_str()]),
        "err_update_extract",
    )
}

#[cfg(target_os = "windows")]
fn start_command(exe: &Path) -> Command {
    use std::os::windows::process::CommandExt as _;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let mut command = Command::new(exe);
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    command
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub(super) fn install(_: &Path, _: &Path, _: &str, _: &str, _: u64) -> Result<Command> {
    Err(LocalizedError::new("err_update_install").detail(std::env::consts::OS).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_update_helper_arguments() {
        assert_eq!(installer_args(["app"]), InstallerArgs::Normal);
        assert_eq!(installer_args(["app", "--other", "x"]), InstallerArgs::Normal);
        let setup = r"C:\Temp\setup.exe";
        let exe = r"C:\Program Files\App\app.exe";
        let sha = "a".repeat(64);
        assert_eq!(
            installer_args(["app", UPDATE_INSTALL_ARG, setup, exe, "42", &sha, "1024"]),
            InstallerArgs::Install {
                setup: PathBuf::from(setup),
                exe: PathBuf::from(exe),
                pid: 42,
                sha256: sha.clone(),
                size: 1024,
            }
        );
        assert_eq!(installer_args(["app", UPDATE_INSTALL_ARG]), InstallerArgs::Invalid);
        assert_eq!(installer_args(["app", UPDATE_INSTALL_ARG, "setup", "exe"]), InstallerArgs::Invalid);
        assert_eq!(
            installer_args(["app", UPDATE_INSTALL_ARG, "setup", "exe", "nope", &sha, "10"]),
            InstallerArgs::Invalid
        );
        assert_eq!(
            installer_args(["app", UPDATE_INSTALL_ARG, "setup", "exe", "1", "short-sha", "10"]),
            InstallerArgs::Invalid
        );
        assert_eq!(
            installer_args(["app", UPDATE_INSTALL_ARG, "setup", "exe", "1", &sha, "0"]),
            InstallerArgs::Invalid
        );
        assert_eq!(
            installer_args(["app", UPDATE_INSTALL_ARG, "setup", "exe", "1", &sha, "10", "extra"]),
            InstallerArgs::Invalid
        );
    }

    #[test]
    fn replaces_binary_in_place() {
        let dir = std::env::temp_dir().join(format!("shl-updater-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (exe, new) = (dir.join("app"), dir.join("new-app"));
        fs::write(&exe, "old").unwrap();
        fs::write(&new, "new").unwrap();
        replace_binary(&new, &exe).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "new");
        assert!(!with_suffix(&exe, ".new").exists());
        assert!(is_writable(&dir));
        let found = find_entry(&dir, &|p: &Path| p.file_name().is_some_and(|n| n == "app"));
        assert_eq!(found, Some(exe));
        assert_eq!(with_suffix(Path::new("/a/b.exe"), ".old"), PathBuf::from("/a/b.exe.old"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
