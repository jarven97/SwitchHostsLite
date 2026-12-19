//! macOS elevated hosts write via `AuthorizationExecuteWithPrivileges`.

use std::{fs, path::Path};

use anyhow::Result;

use super::{hosts_path, write_tmp};
use crate::i18n::LocalizedError;

/// Write the hosts as root through `AuthorizationExecuteWithPrivileges`,
/// reusing a process-lifetime cached authorization: the password prompt
/// appears once per app run, later writes are silent until it expires.
/// This is SwitchHosts' unsigned-build path; the SMAppService daemon it
/// prefers needs Developer ID signing.
pub(super) fn write_elevated(content: &str) -> Result<()> {
    let tmp = write_tmp(content)?;
    let result = elevate_copy(&tmp, Path::new("/etc/hosts")).map_err(|err| {
        match err.downcast::<AuthExecError>() {
            Ok(exec) => LocalizedError::new("err_auth_failed").detail(exec.to_string()).into(),
            Err(err) => err,
        }
    });
    let _ = fs::remove_file(&tmp);
    result?;
    // wait() may have reaped an unrelated exited child (a browser profile),
    // so the exit status alone can't prove the copy landed.
    if fs::read(hosts_path()?)
        .map(|bytes| bytes != content.as_bytes())
        .unwrap_or(true)
    {
        return Err(LocalizedError::new("err_write_hosts").into());
    }
    flush_dns_aewp();
    Ok(())
}

mod security_ffi {
    use std::ffi::c_void;

    pub type AuthorizationRef = *mut c_void;
    pub type OSStatus = i32;

    pub const ERR_AUTHORIZATION_SUCCESS: OSStatus = 0;
    pub const ERR_AUTHORIZATION_CANCELED: OSStatus = -60006;
    pub const ERR_AUTHORIZATION_INVALID_REF: OSStatus = -60002;
    pub const ERR_AUTHORIZATION_DENIED: OSStatus = -60005;

    pub const K_AUTH_FLAG_INTERACTION_ALLOWED: u32 = 1 << 0;
    pub const K_AUTH_FLAG_EXTEND_RIGHTS: u32 = 1 << 1;
    pub const K_AUTH_FLAG_PREAUTHORIZE: u32 = 1 << 4;

    #[repr(C)]
    pub struct AuthorizationItem {
        pub name: *const u8,
        pub value_length: usize,
        pub value: *mut c_void,
        pub flags: u32,
    }

    #[repr(C)]
    pub struct AuthorizationRights {
        pub count: u32,
        pub items: *mut AuthorizationItem,
    }

    unsafe extern "C" {
        pub fn AuthorizationCreate(
            rights: *const AuthorizationRights,
            environment: *const c_void,
            flags: u32,
            authorization: *mut AuthorizationRef,
        ) -> OSStatus;
        pub fn AuthorizationFree(authorization: AuthorizationRef, flags: u32) -> OSStatus;
        pub fn AuthorizationExecuteWithPrivileges(
            authorization: AuthorizationRef,
            path_to_tool: *const u8,
            options: u32,
            arguments: *const *const u8,
            communications_pipe: *mut *mut c_void,
        ) -> OSStatus;
        pub fn fread(ptr: *mut u8, size: usize, count: usize, stream: *mut c_void) -> usize;
        pub fn fclose(stream: *mut c_void) -> i32;
        pub fn wait(status: *mut i32) -> i32;
    }
}

/// A cached authorization, freed on drop (app exit or invalidation).
struct CachedAuth(security_ffi::AuthorizationRef);

// SAFETY: the ref is a process-scoped opaque pointer; Security.framework
// serialises access internally, and ELEVATE_LOCK keeps use and free apart.
unsafe impl Send for CachedAuth {}

impl Drop for CachedAuth {
    fn drop(&mut self) {
        unsafe { security_ffi::AuthorizationFree(self.0, 0) };
    }
}

static CACHED_AUTH: std::sync::Mutex<Option<CachedAuth>> = std::sync::Mutex::new(None);

/// Serialises elevation so no thread can free the cached ref while another
/// is still executing with it.
static ELEVATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The cached authorization, creating one (with the OS password prompt) on
/// first use.
fn get_or_create_auth() -> Result<security_ffi::AuthorizationRef> {
    let mut guard = CACHED_AUTH.lock().expect("auth mutex poisoned");
    if let Some(cached) = guard.as_ref() {
        return Ok(cached.0);
    }
    let mut item = security_ffi::AuthorizationItem {
        name: c"system.privilege.admin".as_ptr().cast(),
        value_length: 0,
        value: std::ptr::null_mut(),
        flags: 0,
    };
    let rights = security_ffi::AuthorizationRights {
        count: 1,
        items: &mut item,
    };
    let flags = security_ffi::K_AUTH_FLAG_INTERACTION_ALLOWED
        | security_ffi::K_AUTH_FLAG_EXTEND_RIGHTS
        | security_ffi::K_AUTH_FLAG_PREAUTHORIZE;
    let mut auth: security_ffi::AuthorizationRef = std::ptr::null_mut();
    let status =
        unsafe { security_ffi::AuthorizationCreate(&rights, std::ptr::null(), flags, &mut auth) };
    match status {
        security_ffi::ERR_AUTHORIZATION_SUCCESS => {
            *guard = Some(CachedAuth(auth));
            Ok(auth)
        }
        security_ffi::ERR_AUTHORIZATION_CANCELED => Err(LocalizedError::new("err_auth_cancelled").into()),
        other => Err(LocalizedError::new("err_auth_failed")
            .detail(format!("AuthorizationCreate: OSStatus {other}"))
            .into()),
    }
}

fn invalidate_cached_auth() {
    *CACHED_AUTH.lock().expect("auth mutex poisoned") = None;
}

/// An expired or revoked cached ref: re-creating it re-prompts the user.
fn is_auth_stale(status: security_ffi::OSStatus) -> bool {
    status == security_ffi::ERR_AUTHORIZATION_INVALID_REF
        || status == security_ffi::ERR_AUTHORIZATION_DENIED
}

/// `cp src dst` then `chmod 644 dst` as root with the cached authorization.
fn elevate_copy(src: &Path, dst: &Path) -> Result<()> {
    let _lock = ELEVATE_LOCK.lock().expect("elevate lock poisoned");
    let attempt = |auth: security_ffi::AuthorizationRef| -> Result<()> {
        let src = cstring(src)?;
        let dst = cstring(dst)?;
        let cp_args = [src.as_ptr().cast(), dst.as_ptr().cast(), std::ptr::null()];
        run_privileged(auth, c"/bin/cp".as_ptr().cast(), cp_args.as_ptr())?;
        let chmod_args = [c"644".as_ptr().cast(), dst.as_ptr().cast(), std::ptr::null()];
        run_privileged(auth, c"/bin/chmod".as_ptr().cast(), chmod_args.as_ptr())
    };
    let auth = get_or_create_auth()?;
    match attempt(auth) {
        Err(err) if err.downcast_ref::<AuthExecError>().is_some_and(|e| is_auth_stale(e.0)) => {
            invalidate_cached_auth();
            attempt(get_or_create_auth()?)
        }
        result => result,
    }
}

/// AEWP failed with an OSStatus; kept as a typed error so the stale-ref
/// retry can match the code instead of parsing a message.
#[derive(Debug)]
struct AuthExecError(security_ffi::OSStatus);

impl std::fmt::Display for AuthExecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AuthorizationExecuteWithPrivileges: OSStatus {}", self.0)
    }
}

impl std::error::Error for AuthExecError {}

fn cstring(path: &Path) -> Result<std::ffi::CString> {
    std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| LocalizedError::new("err_write_hosts").into())
}

/// Run a tool as root via AEWP and report its exit status. AEWP is
/// deprecated since 10.7 but still works (Homebrew and Sparkle use it);
/// its replacement, a blessed helper daemon, requires Developer ID signing.
fn run_privileged(
    auth: security_ffi::AuthorizationRef,
    tool: *const u8,
    args: *const *const u8,
) -> Result<()> {
    let mut pipe: *mut std::ffi::c_void = std::ptr::null_mut();
    let status =
        unsafe { security_ffi::AuthorizationExecuteWithPrivileges(auth, tool, 0, args, &mut pipe) };
    if status != security_ffi::ERR_AUTHORIZATION_SUCCESS {
        return Err(AuthExecError(status).into());
    }
    // Drain the child's stdout to EOF: this blocks until it exits.
    if !pipe.is_null() {
        let mut buf = [0u8; 256];
        while unsafe { security_ffi::fread(buf.as_mut_ptr(), 1, buf.len(), pipe) } > 0 {}
        unsafe { security_ffi::fclose(pipe) };
    }
    // Reap one exited child. This may be an unrelated one (a browser
    // profile that just quit) instead of the tool, so the status can't be
    // attributed and callers verify the effect instead; the tool's zombie
    // is reaped by the next elevation.
    let mut wstatus = 0i32;
    unsafe { security_ffi::wait(&mut wstatus) };
    Ok(())
}

/// Best-effort DNS cache flush as root with the cached authorization, so
/// it never adds a prompt. A failure here doesn't fail the write.
fn flush_dns_aewp() {
    let Ok(_lock) = ELEVATE_LOCK.lock() else { return };
    let Ok(auth) = get_or_create_auth() else { return };
    let flush_args = [c"-flushcache".as_ptr().cast(), std::ptr::null()];
    let _ = run_privileged(auth, c"/usr/bin/dscacheutil".as_ptr().cast(), flush_args.as_ptr());
    let hup_args = [c"-HUP".as_ptr().cast(), c"mDNSResponder".as_ptr().cast(), std::ptr::null()];
    let _ = run_privileged(auth, c"/usr/bin/killall".as_ptr().cast(), hup_args.as_ptr());
}
