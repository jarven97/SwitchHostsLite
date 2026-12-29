use std::fmt;
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::Result;
use sha2::{Digest as _, Sha256};

use super::version::{atom_tags, expanded_manifest_url, newest_release, newest_tag, override_source, parse_manifest, repo};
use super::{Asset, DOWNLOAD_TIMEOUT, MANIFEST_TIMEOUT, MAX_MANIFEST_BYTES, Manifest, ReleaseEntry, Source};
use crate::http;
use crate::i18n::{Localize as _, LocalizedError};

/// Resolve the newest release's manifest, pre-releases included:
/// `releases/latest` skips them, so test builds would never see an update.
/// The API is rate-limited for anonymous callers, so a failure falls back to
/// github.com's own release pages.
pub(super) fn resolve_source() -> Result<Source> {
    if let Some(source) = override_source() {
        return Ok(source);
    }
    let Some(repo) = repo() else {
        return Err(LocalizedError::new("update_not_configured").into());
    };
    api_source(&repo).or_else(|_| web_source(&repo))
}

fn api_source(repo: &str) -> Result<Source> {
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=20");
    let text = get_text(&url)?;
    let entries: Vec<ReleaseEntry> = serde_json::from_str(&text).localize("err_update_releases")?;
    newest_release(&entries).ok_or_else(|| LocalizedError::new("err_update_releases").into())
}

/// The Atom feed and a release's asset fragment are ordinary web pages, so
/// they do not share the API's anonymous rate limit.
fn web_source(repo: &str) -> Result<Source> {
    let feed = get_text(&format!("https://github.com/{repo}/releases.atom"))?;
    let tags = atom_tags(&feed, repo);
    let tag = newest_tag(&tags).ok_or_else(|| LocalizedError::new("err_update_releases"))?;
    let html = get_text(&format!("https://github.com/{repo}/releases/expanded_assets/{tag}"))?;
    let manifest_url =
        expanded_manifest_url(&html, tag).ok_or_else(|| LocalizedError::new("err_update_releases"))?;
    Ok(Source {
        manifest_url,
        page_url: format!("https://github.com/{repo}/releases/tag/{tag}"),
    })
}

fn get_text(url: &str) -> Result<String> {
    let mut body = http::get_https(url, MANIFEST_TIMEOUT, MAX_MANIFEST_BYTES).localize("err_network")?;
    let mut text = String::new();
    body.read_to_string(&mut text).localize("err_network")?;
    body.finish().localize("err_network")?;
    Ok(text)
}

pub(super) fn fetch_manifest(url: &str) -> Result<Manifest> {
    let mut body = http::get_https(url, MANIFEST_TIMEOUT, MAX_MANIFEST_BYTES).localize("err_network")?;
    let mut text = String::new();
    body.read_to_string(&mut text).localize("err_network")?;
    body.finish().localize("err_network")?;
    parse_manifest(&text)
}

/// The download was cancelled by the user; not shown as an error.
#[derive(Debug)]
pub(super) struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cancelled")
    }
}

impl std::error::Error for Cancelled {}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Check a downloaded archive against the manifest.
pub(super) fn verify(size: u64, sha256: &str, asset: &Asset) -> Result<()> {
    if size != asset.size {
        let detail = format!("size {size}, expected {}", asset.size);
        return Err(LocalizedError::new("err_update_checksum").detail(detail).into());
    }
    if !sha256.eq_ignore_ascii_case(&asset.sha256) {
        let detail = format!("sha256 {sha256}, expected {}", asset.sha256);
        return Err(LocalizedError::new("err_update_checksum").detail(detail).into());
    }
    Ok(())
}

/// Re-hash an already downloaded file on disk against expected size and SHA-256.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn verify_file(path: &Path, expected_size: u64, expected_sha256: &str) -> Result<()> {
    let mut file = fs::File::open(path).localize("err_update_checksum")?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf).localize("err_update_checksum")?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    if size != expected_size {
        let detail = format!("size {size}, expected {expected_size}");
        return Err(LocalizedError::new("err_update_checksum").detail(detail).into());
    }
    let actual = hex(&hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        let detail = format!("sha256 {actual}, expected {expected_sha256}");
        return Err(LocalizedError::new("err_update_checksum").detail(detail).into());
    }
    Ok(())
}

/// Download `asset` to `dest`, counting bytes in `progress`, then verify it.
pub(super) fn download(asset: &Asset, dest: &Path, progress: &AtomicU64, cancel: &AtomicBool) -> Result<()> {
    let mut body = http::get_https(&asset.url, DOWNLOAD_TIMEOUT, asset.size).localize("err_update_download")?;
    let mut file = fs::File::create(dest).localize("err_update_download")?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 64 * 1024];
    let mut size = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = fs::remove_file(dest);
            return Err(Cancelled.into());
        }
        let n = body.read(&mut buf).localize("err_update_download")?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).localize("err_update_download")?;
        size += n as u64;
        progress.store(size, Ordering::Relaxed);
    }
    body.finish().localize("err_update_download")?;
    file.sync_all().localize("err_update_download")?;
    verify(size, &hex(&hasher.finalize()), asset)
}

/// A fresh, uniquely named scratch directory for one update.
pub(super) fn work_dir(version: &str) -> Result<PathBuf> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let safe_version: String = version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    let safe_version = if safe_version.is_empty() || safe_version == "." || safe_version == ".." {
        "pkg"
    } else {
        safe_version.as_str()
    };
    let pid = std::process::id();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("switch-hosts-lite-update-{safe_version}-{pid}-{seq}"));
    fs::create_dir(&dir).localize("err_update_download")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

/// Remove scratch directories left by earlier updates. The Windows helper
/// cannot delete its own copy while it runs, so its directory stays behind.
pub(super) fn remove_stale_update_dirs() {
    let Ok(entries) = std::env::temp_dir().read_dir() else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with("switch-hosts-lite-update-") {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_size_and_checksum() {
        let digest = hex(&Sha256::digest(b"abc"));
        assert_eq!(digest, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let asset = Asset { url: String::new(), sha256: digest.to_uppercase(), size: 3 };
        assert!(verify(3, &digest, &asset).is_ok());
        assert!(verify(4, &digest, &asset).is_err());
        assert!(verify(3, &hex(&Sha256::digest(b"abd")), &asset).is_err());
    }

    /// Downloads a release package into a folder by hand:
    /// `SHL_TEST_MANIFEST_URL=http://127.0.0.1:8765/latest.json
    /// cargo test simulate_update -- --ignored`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn simulate_update() {
        use super::super::version::{evaluate, platform_key, url_file_name};

        let url = std::env::var("SHL_TEST_MANIFEST_URL").unwrap();
        let release = evaluate(fetch_manifest(&url).unwrap(), "0.0.0", &platform_key()).expect("a newer release");
        let asset = release.asset.expect("an archive for this platform");

        let dir = std::env::temp_dir().join(format!("shl-update-folder-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join(url_file_name(&asset.url));
        let progress = AtomicU64::new(0);
        let cancelled = download(&asset, &archive, &progress, &AtomicBool::new(true)).unwrap_err();
        assert!(cancelled.is::<Cancelled>() && !archive.exists());
        download(&asset, &archive, &progress, &AtomicBool::new(false)).unwrap();
        assert_eq!(progress.load(Ordering::Relaxed), asset.size);
        assert!(archive.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
