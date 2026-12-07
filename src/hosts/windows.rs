//! Windows hosts path discovery and elevated `runas` helper writes.

use std::path::PathBuf;

/// Argument that marks the elevated child started by `write_elevated`:
/// `--elevated-write-hosts <staged file>`.
pub(super) const ELEVATED_WRITE_ARG: &str = "--elevated-write-hosts";

/// The command line of the elevated child, besides the program itself.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ElevatedArgs {
    /// An ordinary launch.
    Normal,
    /// The helper was started with a malformed command line.
    Invalid,
    /// Replace the system hosts with the staged file.
    Write(PathBuf),
}

/// Only exactly the flag and its path count, so an ordinary launch, also with
/// other arguments, never writes the hosts.
pub(super) fn elevated_args<I, S>(args: I) -> ElevatedArgs
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    let args: Vec<std::ffi::OsString> = args.into_iter().map(Into::into).collect();
    if args
        .get(1)
        .is_none_or(|arg| arg.as_os_str() != std::ffi::OsStr::new(ELEVATED_WRITE_ARG))
    {
        return ElevatedArgs::Normal;
    }
    match args.as_slice() {
        [_, _, src] => ElevatedArgs::Write(PathBuf::from(src)),
        _ => ElevatedArgs::Invalid,
    }
}

#[cfg(windows)]
mod imp {
    use std::{fs, path::Path};

    use anyhow::Result;
    use windows_sys::Win32::{
        Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS},
        System::{
            Environment::ExpandEnvironmentStringsW,
            Registry::{
                HKEY_LOCAL_MACHINE, REG_EXPAND_SZ, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ,
                RRF_RT_REG_SZ, RegGetValueW,
            },
            SystemInformation::GetSystemWindowsDirectoryW,
        },
    };

    use super::{ELEVATED_WRITE_ARG, ElevatedArgs, elevated_args};
    use crate::hosts::{hosts_path, write_tmp};
    use crate::i18n::{Localize as _, LocalizedError};
    use crate::windows::{hidden_command, wide, wide_os};

    /// The text of `buf` up to its first NUL.
    fn text(buf: &[u16]) -> Option<String> {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16(&buf[..len]).ok()
    }

    /// `DataBasePath` of the TCP/IP parameters with environment variables expanded.
    pub(in crate::hosts) fn database_dir() -> Option<String> {
        let key = wide(r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters");
        let name = wide("DataBasePath");
        let mut buf = vec![0u16; 260];
        loop {
            let mut kind = 0;
            let mut size = u32::try_from(buf.len() * 2).ok()?;
            let status = unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    key.as_ptr(),
                    name.as_ptr(),
                    RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
                    &mut kind,
                    buf.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            match status {
                ERROR_SUCCESS => {
                    buf.truncate(size as usize / 2);
                    return if kind == REG_EXPAND_SZ {
                        expand(&buf)
                    } else {
                        text(&buf)
                    };
                }
                ERROR_MORE_DATA => buf.resize((size as usize).div_ceil(2).max(buf.len() + 1), 0),
                _ => return None,
            }
        }
    }

    fn expand(value: &[u16]) -> Option<String> {
        let len = value.iter().position(|&c| c == 0).unwrap_or(value.len());
        let src: Vec<u16> = value[..len].iter().copied().chain([0]).collect();
        let mut buf = vec![0u16; 260];
        loop {
            let size = u32::try_from(buf.len()).ok()?;
            // The returned length includes the NUL, also when the buffer is too small.
            match unsafe { ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), size) } as usize {
                0 => return None,
                n if n <= buf.len() => return text(&buf[..n]),
                n => buf.resize(n, 0),
            }
        }
    }

    pub(in crate::hosts) fn windows_dir() -> Option<String> {
        let mut buf = vec![0u16; 260];
        loop {
            let size = u32::try_from(buf.len()).ok()?;
            // The length excludes the NUL on success and includes it when the buffer is too small.
            match unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), size) } as usize {
                0 => return None,
                n if n < buf.len() => return text(&buf[..n]),
                n => buf.resize(n, 0),
            }
        }
    }

    /// When this process is the elevated helper started by `write_elevated`, write
    /// the staged hosts and exit. An ordinary launch returns immediately.
    pub fn run_as_elevated_helper() {
        match elevated_args(std::env::args_os()) {
            ElevatedArgs::Normal => {}
            ElevatedArgs::Invalid => {
                eprintln!("elevated helper: expected {ELEVATED_WRITE_ARG} <staged hosts>");
                std::process::exit(1);
            }
            ElevatedArgs::Write(src) => {
                let code = match replace_hosts_from(&src) {
                    Ok(()) => 0,
                    Err(err) => {
                        eprintln!("elevated helper: {err:#}");
                        1
                    }
                };
                std::process::exit(code);
            }
        }
    }

    fn replace_hosts_from(src: &Path) -> Result<()> {
        let content = fs::read(src).localize("err_write_hosts")?;
        fs::write(hosts_path()?, content).localize("err_write_hosts")?;
        flush_dns();
        Ok(())
    }

    pub(in crate::hosts) fn flush_dns() {
        let _ = hidden_command("ipconfig").arg("/flushdns").output();
    }

    /// Overwrite the hosts from an elevated copy of this executable, which shows
    /// the UAC prompt, then check that the hosts holds what was intended.
    pub(in crate::hosts) fn write_elevated(content: &str) -> Result<()> {
        let hosts = hosts_path()?;
        let tmp = write_tmp(content)?;
        let result = run_elevated(&tmp);
        let _ = fs::remove_file(&tmp);
        result?;
        if fs::read(hosts).ok().as_deref() != Some(content.as_bytes()) {
            return Err(LocalizedError::new("err_hosts_mismatch").into());
        }
        Ok(())
    }

    /// Start this executable with `--elevated-write-hosts` and the staged hosts,
    /// showing the UAC prompt, and check that the helper succeeded.
    fn run_elevated(src: &Path) -> Result<()> {
        use std::ffi::OsString;
        let exe = std::env::current_exe()
            .map_err(|err| LocalizedError::new("err_auth_failed").detail(err))?;
        // Windows splits this with CommandLineToArgvW, which, unlike `cmd`, does
        // not expand `%`, so a temp path containing one survives. NTFS forbids `"`
        // in names, so the surrounding quotes cannot be escaped away.
        let mut params = OsString::from(ELEVATED_WRITE_ARG);
        params.push(" \"");
        params.push(src.as_os_str());
        params.push("\"");
        let code = run_elevated_process(&exe, &params, "err_write_hosts")?;
        debug_assert_eq!(code, 0);
        Ok(())
    }

    /// Start `program` with the `runas` verb and `params`, wait for it, and return
    /// its exit code. Windows shows the UAC prompt; a refused elevation is an
    /// error. A nonzero exit code is `Err` with `exit_key`. The child runs hidden:
    /// callers either show no UI of their own or the child is a silent helper.
    pub fn run_elevated_process(
        program: &Path,
        params: &std::ffi::OsStr,
        exit_key: &'static str,
    ) -> Result<u32> {
        use std::{mem, ptr};
        use windows_sys::Win32::{
            Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError, WAIT_OBJECT_0},
            System::{
                Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
                Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
            },
            UI::{
                Shell::{
                    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
                    SHELLEXECUTEINFOW, ShellExecuteExW,
                },
                WindowsAndMessaging::SW_HIDE,
            },
        };

        let verb = wide("runas");
        let file = wide_os(program.as_os_str());
        let params = wide_os(params);

        // ShellExecuteExW needs an STA thread. A fresh one keeps the UI thread's
        // COM state untouched and matches the synchronous write path.
        std::thread::scope(|scope| {
            scope
                .spawn(move || unsafe {
                    let hr = CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32);
                    let com = hr >= 0;
                    let mut info: SHELLEXECUTEINFOW = mem::zeroed();
                    info.cbSize = mem::size_of::<SHELLEXECUTEINFOW>() as u32;
                    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
                    info.lpVerb = verb.as_ptr();
                    info.lpFile = file.as_ptr();
                    info.lpParameters = params.as_ptr();
                    info.nShow = SW_HIDE;

                    if ShellExecuteExW(&mut info) == 0 {
                        let err = GetLastError();
                        if com {
                            CoUninitialize();
                        }
                        return Err(if err == ERROR_CANCELLED {
                            LocalizedError::new("err_auth_cancelled").into()
                        } else {
                            LocalizedError::new("err_auth_failed")
                                .detail(format!("ShellExecuteExW: error {err}"))
                                .into()
                        });
                    }
                    let process = info.hProcess;
                    if process.is_null() {
                        if com {
                            CoUninitialize();
                        }
                        return Err(LocalizedError::new("err_auth_failed")
                            .detail("no process handle")
                            .into());
                    }
                    let wait = WaitForSingleObject(process, INFINITE);
                    let mut code = 0u32;
                    let exit_known =
                        wait == WAIT_OBJECT_0 && GetExitCodeProcess(process, &mut code) != 0;
                    CloseHandle(process);
                    if com {
                        CoUninitialize();
                    }
                    if !exit_known {
                        return Err(LocalizedError::new("err_auth_failed")
                            .detail(format!("WaitForSingleObject: {wait}"))
                            .into());
                    }
                    if code == 0 {
                        Ok(0)
                    } else {
                        Err(LocalizedError::new(exit_key)
                            .detail(format!("elevated helper exit code {code}"))
                            .into())
                    }
                })
                .join()
                .map_err(|_| LocalizedError::new("err_auth_failed"))?
        })
    }
}

#[cfg(windows)]
pub(super) use imp::{database_dir, flush_dns, windows_dir, write_elevated};
#[cfg(windows)]
pub use imp::{run_as_elevated_helper, run_elevated_process};
