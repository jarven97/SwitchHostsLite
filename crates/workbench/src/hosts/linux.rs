//! Linux elevated hosts write via `pkexec /bin/cp`, matching SwitchHosts'
//! polkit elevation strategy without invoking a shell.

#[cfg(target_os = "linux")]
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::Result;

#[cfg(target_os = "linux")]
use super::{hosts_path, write_tmp};
use crate::i18n::LocalizedError;

/// Write `/etc/hosts` as root through `pkexec /bin/cp`.
///
/// POSIX `cp` opens an existing destination with `O_WRONLY|O_TRUNC` and writes
/// into the existing inode, preserving `/etc/hosts`'s `root:root 644` ownership
/// and mode without shell escaping hazards.
#[cfg(target_os = "linux")]
pub(super) fn write_elevated(content: &str) -> Result<()> {
    let dst = hosts_path()?;
    let tmp = write_tmp(content)?;
    let result = elevate_copy(&tmp, dst);
    let _ = fs::remove_file(&tmp);
    result?;
    if fs::read(dst)
        .map(|bytes| bytes != content.as_bytes())
        .unwrap_or(true)
    {
        return Err(LocalizedError::new("err_write_hosts")
            .detail("hosts content did not match after write")
            .into());
    }
    flush_dns();
    Ok(())
}

#[cfg(target_os = "linux")]
fn resolve_tool(preferred: &'static str, fallback: &'static str) -> &'static str {
    if Path::new(preferred).is_file() {
        preferred
    } else {
        fallback
    }
}

#[cfg(target_os = "linux")]
fn elevate_copy(src: &Path, dst: &Path) -> Result<()> {
    let pkexec = resolve_tool("/usr/bin/pkexec", "pkexec");
    let mut cmd = Command::new(pkexec);
    if dst.exists() {
        // Preserve existing inode, ownership, and permissions on `/etc/hosts`.
        let cp = resolve_tool("/bin/cp", "/usr/bin/cp");
        cmd.args([cp, "--"]).arg(src).arg(dst);
    } else {
        // Create missing `/etc/hosts` world-readable instead of inheriting `0600`.
        let install = resolve_tool("/usr/bin/install", "install");
        cmd.args([install, "-m", "0644", "--"]).arg(src).arg(dst);
    }
    let output = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|err| LocalizedError::new("err_auth_failed").detail(format!("pkexec: {err}")))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    classify_pkexec_failure(output.status.code(), stderr.trim())
}

/// Map non-zero `pkexec(1)` exit codes to localized errors:
/// - `126`: authentication failed or user dismissed the polkit prompt
/// - `127`: polkit policy refused authorization (or target program missing)
/// - other: exit status from `/bin/cp`
pub(super) fn classify_pkexec_failure(code: Option<i32>, stderr: &str) -> Result<()> {
    match code {
        Some(126) => Err(LocalizedError::new("err_auth_cancelled").into()),
        Some(127) => {
            let detail = if stderr.is_empty() {
                "polkit refused the action (exit 127)".to_string()
            } else {
                stderr.to_string()
            };
            Err(LocalizedError::new("err_auth_failed").detail(detail).into())
        }
        other => {
            let code_text = other
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signal".to_string());
            let detail = if stderr.is_empty() {
                format!("pkexec exit {code_text}")
            } else {
                format!("pkexec exit {code_text}: {stderr}")
            };
            Err(LocalizedError::new("err_write_hosts").detail(detail).into())
        }
    }
}

/// Best-effort DNS cache flush on systemd-resolved distros.
#[cfg(target_os = "linux")]
pub(super) fn flush_dns() {
    let resolvectl = resolve_tool("/usr/bin/resolvectl", "resolvectl");
    let _ = Command::new(resolvectl)
        .arg("flush-caches")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;

    #[test]
    fn classifies_pkexec_exit_codes() {
        let cancelled = classify_pkexec_failure(Some(126), "Dismissed").unwrap_err();
        let cancelled_loc = cancelled.downcast_ref::<LocalizedError>().expect("localized");
        assert_eq!(cancelled_loc.message_in(Lang::En), "Authorization was cancelled");

        let denied = classify_pkexec_failure(Some(127), "Not authorized").unwrap_err();
        let denied_loc = denied.downcast_ref::<LocalizedError>().expect("localized");
        assert_eq!(denied_loc.message_in(Lang::En), "Authorization failed: Not authorized");

        let cp_err = classify_pkexec_failure(Some(1), "cp: read-only file system").unwrap_err();
        let cp_loc = cp_err.downcast_ref::<LocalizedError>().expect("localized");
        assert_eq!(
            cp_loc.message_in(Lang::En),
            "Failed to write the hosts file: pkexec exit 1: cp: read-only file system"
        );
    }
}
