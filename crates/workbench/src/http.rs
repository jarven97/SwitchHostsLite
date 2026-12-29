//! HTTP(S) GET through the curl that ships with macOS and Windows 10+, which
//! keeps a TLS stack out of the binary. Shared by the updater and remote hosts.

use std::io::{self, Read};
#[cfg(target_os = "windows")]
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::Duration;

const USER_AGENT: &str = concat!("SwitchHostsLite/", env!("CARGO_PKG_VERSION"));
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// A response body streamed from curl's stdout.
pub struct Body {
    child: Child,
    stdout: ChildStdout,
    received: u64,
    max_len: u64,
}

#[cfg(target_os = "macos")]
fn curl() -> io::Result<Command> {
    Ok(Command::new("/usr/bin/curl"))
}

#[cfg(target_os = "windows")]
fn windows_system_dir() -> Option<PathBuf> {
    use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
    let mut buf = vec![0u16; 260];
    loop {
        let size = u32::try_from(buf.len()).ok()?;
        // SAFETY: buf is writable for size u16s.
        let n = unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), size) } as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            return String::from_utf16(&buf[..n]).ok().map(PathBuf::from);
        }
        buf.resize(n, 0);
    }
}

#[cfg(target_os = "windows")]
fn curl() -> io::Result<Command> {
    let curl_path = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .or_else(windows_system_dir)
        .map(|root| root.join("System32").join("curl.exe"))
        .filter(|path| path.is_file())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "curl.exe not found in System32"))?;
    Ok(crate::windows::hidden_command(curl_path))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn curl() -> io::Result<Command> {
    Ok(Command::new("curl"))
}

fn max_time_secs(timeout: Duration) -> u64 {
    timeout.as_secs().max(1)
}

/// Start a GET of `url` that fails on an HTTP error status, after
/// `timeout` or when the body is longer than `max_len`.
pub fn get(url: &str, timeout: Duration, max_len: u64) -> io::Result<Body> {
    get_with_protos(url, timeout, max_len, "=http,https")
}

/// HTTPS-only GET that refuses plaintext HTTP and HTTPS-to-HTTP redirects.
pub fn get_https(url: &str, timeout: Duration, max_len: u64) -> io::Result<Body> {
    get_with_protos(url, timeout, max_len, "=https")
}

fn get_with_protos(url: &str, timeout: Duration, max_len: u64, protos: &str) -> io::Result<Body> {
    let mut command = curl()?;
    let mut child = command
        // Must come first: ignores the user's .curlrc.
        .arg("--disable")
        .args(["--silent", "--show-error", "--fail", "--location", "--max-redirs", "10"])
        .args(["--proto", protos, "--proto-redir", protos])
        .arg("--connect-timeout")
        .arg(CONNECT_TIMEOUT.as_secs().to_string())
        .arg("--max-time")
        .arg(max_time_secs(timeout).to_string())
        .arg("--max-filesize")
        .arg(max_len.to_string())
        .arg("--user-agent")
        .arg(USER_AGENT)
        .arg("--url")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| io::Error::new(err.kind(), format!("curl: {err}")))?;
    let stdout = child.stdout.take().expect("piped stdout");
    Ok(Body { child, stdout, received: 0, max_len })
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.stdout.read(buf)?;
        self.received += n as u64;
        if self.received > self.max_len {
            return Err(io::Error::other(format!("response longer than {} bytes", self.max_len)));
        }
        Ok(n)
    }
}

impl Body {
    /// Once the body was read to the end: curl's error if the transfer failed.
    pub fn finish(mut self) -> io::Result<()> {
        let mut stderr = String::new();
        if let Some(mut pipe) = self.child.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        let status = self.child.wait()?;
        if status.success() {
            return Ok(());
        }
        Err(io::Error::other(format!("curl: {status} {}", stderr.trim())))
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_time_clamps_subsecond_durations() {
        assert_eq!(max_time_secs(Duration::from_millis(0)), 1);
        assert_eq!(max_time_secs(Duration::from_millis(250)), 1);
        assert_eq!(max_time_secs(Duration::from_secs(30)), 30);
    }

    #[cfg(unix)]
    #[test]
    fn body_enforces_max_len_and_finish() {
        let spawn_echo = |script: &str, max_len: u64| -> Body {
            let mut child = Command::new("/bin/sh")
                .args(["-c", script])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let stdout = child.stdout.take().unwrap();
            Body { child, stdout, received: 0, max_len }
        };

        let mut ok_body = spawn_echo("printf 'hello'", 5);
        let mut buf = String::new();
        ok_body.read_to_string(&mut buf).unwrap();
        assert_eq!(buf, "hello");
        ok_body.finish().unwrap();

        let mut too_long = spawn_echo("printf 'hello!'", 5);
        let mut s = String::new();
        assert!(too_long.read_to_string(&mut s).is_err());

        let mut failed = spawn_echo("echo boom >&2; exit 2", 64);
        let mut out = Vec::new();
        failed.read_to_end(&mut out).unwrap();
        let err = failed.finish().unwrap_err().to_string();
        assert!(err.contains("boom"), "{err}");
    }
}