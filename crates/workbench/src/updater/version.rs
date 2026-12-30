use anyhow::Result;

use super::{Asset, CHECK_INTERVAL_SECS, MAX_NOTES_CHARS, Manifest, Release, ReleaseEntry, Source};
use crate::i18n::{Localize as _, LocalizedError};

/// `owner/repo` from a GitHub URL, `None` for anything else or for the
/// `OWNER` placeholder that ships in Cargo.toml.
pub(super) fn parse_repo(value: &str) -> Option<String> {
    let value = value.trim().trim_end_matches('/');
    let value = value.strip_suffix(".git").unwrap_or(value);
    let path = ["https://github.com/", "http://github.com/", "github.com/"]
        .iter()
        .find_map(|prefix| value.strip_prefix(prefix))
        .unwrap_or(value);
    let mut parts = path.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let valid = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    (parts.next().is_none() && valid(owner) && valid(name) && !owner.eq_ignore_ascii_case("OWNER"))
        .then(|| format!("{owner}/{name}"))
}

/// The repository named at build time by `SHL_UPDATE_REPO` or, failing that,
/// by `repository` in Cargo.toml.
pub(super) fn repo() -> Option<String> {
    let configured = option_env!("SHL_UPDATE_REPO").filter(|s| !s.trim().is_empty());
    parse_repo(configured.unwrap_or(env!("CARGO_PKG_REPOSITORY")))
}

/// A debug build can point the check at a local manifest server.
pub(super) fn override_source() -> Option<Source> {
    #[cfg(debug_assertions)]
    if let Ok(manifest_url) = std::env::var("SHL_UPDATE_MANIFEST_URL") {
        let page_url = repo().map_or_else(|| manifest_url.clone(), |repo| release_page(&repo));
        return Some(Source { manifest_url, page_url });
    }
    None
}

#[cfg(debug_assertions)]
fn release_page(repo: &str) -> String {
    format!("https://github.com/{repo}/releases/latest")
}

/// Whether this build knows where to look for updates.
pub fn is_configured() -> bool {
    override_source().is_some() || repo().is_some()
}

/// Key of this platform's archive in the manifest, such as `macos-aarch64`.
pub(super) fn platform_key() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// `major.minor.patch` and the pre-release part of a version such as
/// `v1.2.3-beta.1+build`.
pub(super) fn parse_version(version: &str) -> Option<([u64; 3], Option<&str>)> {
    let version = version.trim();
    let version = version.strip_prefix('v').unwrap_or(version);
    let (version, build) = match version.split_once('+') {
        Some((v, b)) => (v, Some(b)),
        None => (version, None),
    };
    if build.is_some_and(|b| {
        b.split('.').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    }) {
        return None;
    }
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre)),
        Some(_) => return None,
        None => (version, None),
    };
    if pre.is_some_and(|pre| {
        pre.split('.').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    }) {
        return None;
    }
    let mut numbers = core.split('.').map(|n| n.parse::<u64>().ok());
    let parsed = [numbers.next()??, numbers.next()??, numbers.next()??];
    numbers.next().is_none().then_some((parsed, pre))
}

/// Semver precedence of two pre-release parts.
fn compare_pre(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let mut a = a.split('.');
    let mut b = b.split('.');
    loop {
        let ordering = match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(x), Some(y)) => match (x.parse::<u64>(), y.parse::<u64>()) {
                (Ok(x), Ok(y)) => x.cmp(&y),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                (Err(_), Err(_)) => x.cmp(y),
            },
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
}

/// Whether `candidate` is a later version than `current`; unparsable
/// versions never are.
pub(super) fn is_newer(candidate: &str, current: &str) -> bool {
    use std::cmp::Ordering;
    let (Some((a, a_pre)), Some((b, b_pre))) = (parse_version(candidate), parse_version(current)) else {
        return false;
    };
    match a.cmp(&b) {
        Ordering::Equal => match (a_pre, b_pre) {
            (None, Some(_)) => true,
            (Some(x), Some(y)) => compare_pre(x, y) == Ordering::Greater,
            _ => false,
        },
        ordering => ordering == Ordering::Greater,
    }
}

pub(super) fn parse_manifest(text: &str) -> Result<Manifest> {
    let manifest: Manifest = serde_json::from_str(text).localize("err_update_manifest")?;
    if parse_version(&manifest.version).is_none() {
        return Err(LocalizedError::new("err_update_manifest").detail(&manifest.version).into());
    }
    Ok(manifest)
}

/// The usable archive for `key`: an HTTPS URL and a well-formed checksum.
pub(super) fn select_asset(manifest: &Manifest, key: &str) -> Option<Asset> {
    let asset = manifest.assets.get(key)?;
    let checksum_ok = asset.sha256.len() == 64 && asset.sha256.chars().all(|c| c.is_ascii_hexdigit());
    let url_ok = asset.url.starts_with("https://")
        && !asset.url.chars().any(|c| c.is_whitespace() || c.is_control());
    (checksum_ok && url_ok && asset.size > 0).then(|| asset.clone())
}

pub(super) fn is_trusted_release_page_url(url: &str) -> bool {
    url.starts_with("https://github.com/")
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// macOS installs by hand from a disk image; manifests older than that flow
/// only carry the zip, which unpacks just as well.
pub(super) fn update_asset(manifest: &Manifest, key: &str) -> Option<Asset> {
    #[cfg(target_os = "macos")]
    if let Some(dmg) = select_asset(manifest, &format!("{key}-dmg")) {
        return Some(dmg);
    }
    select_asset(manifest, key)
}

/// The highest-versioned published release carrying a `latest.json`; drafts,
/// unparsable tags and releases without the manifest are skipped.
pub(super) fn newest_release(entries: &[ReleaseEntry]) -> Option<Source> {
    let mut best: Option<(&ReleaseEntry, &str)> = None;
    for entry in entries {
        if entry.draft || parse_version(&entry.tag_name).is_none() {
            continue;
        }
        let Some(asset) = entry.assets.iter().find(|asset| asset.name == "latest.json") else {
            continue;
        };
        if best.is_none_or(|(best, _)| is_newer(&entry.tag_name, &best.tag_name)) {
            best = Some((entry, &asset.browser_download_url));
        }
    }
    best.map(|(entry, url)| Source {
        manifest_url: url.to_string(),
        page_url: entry.html_url.clone(),
    })
}

/// Release tags linked by the Atom feed for `repo`, in feed order.
pub(super) fn atom_tags(feed: &str, repo: &str) -> Vec<String> {
    let needle = format!("/{repo}/releases/tag/");
    let mut tags = Vec::new();
    let mut rest = feed;
    while let Some(at) = rest.find(&needle) {
        rest = &rest[at + needle.len()..];
        let end = rest.find('"').unwrap_or(rest.len());
        let tag = &rest[..end];
        if parse_version(tag).is_some() && !tags.iter().any(|t| t == tag) {
            tags.push(tag.to_string());
        }
        rest = &rest[end..];
    }
    tags
}

pub(super) fn newest_tag(tags: &[String]) -> Option<&String> {
    tags.iter().reduce(|best, tag| if is_newer(tag, best) { tag } else { best })
}

/// The `latest.json` link inside a release's expanded-assets fragment, whose
/// hrefs are root-relative.
pub(super) fn expanded_manifest_url(html: &str, tag: &str) -> Option<String> {
    let needle = format!("/releases/download/{tag}/latest.json");
    let at = html.find(&needle)?;
    let start = html[..at].rfind('"')? + 1;
    let url = &html[start..at + needle.len()];
    if url.starts_with('/') {
        Some(format!("https://github.com{url}"))
    } else if url.starts_with("https://github.com/") {
        Some(url.to_string())
    } else {
        None
    }
}

/// Whether the version carries a pre-release part such as `-beta.1`.
fn is_pre(version: &str) -> bool {
    parse_version(version).is_some_and(|(_, pre)| pre.is_some())
}

/// A stable build moving to a pre-release confirms once before downloading;
/// every other combination downloads directly.
pub(super) fn needs_confirm(current: &str, target: &str) -> bool {
    parse_version(current).is_some_and(|(_, pre)| pre.is_none()) && is_pre(target)
}

/// The release in `manifest` when it is newer than `current`.
pub(super) fn evaluate(manifest: Manifest, current: &str, key: &str) -> Option<Release> {
    if !is_newer(&manifest.version, current) {
        return None;
    }
    Some(Release {
        asset: update_asset(&manifest, key),
        version: manifest.version.trim().trim_start_matches('v').to_string(),
        notes: truncate_notes(manifest.notes.trim(), MAX_NOTES_CHARS),
    })
}

pub(super) fn truncate_notes(notes: &str, max_chars: usize) -> String {
    match notes.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", notes[..end].trim_end()),
        None => notes.to_string(),
    }
}

pub(super) fn due(last_check: Option<i64>, now: i64) -> bool {
    last_check.is_none_or(|last| now - last >= CHECK_INTERVAL_SECS || last > now)
}

/// File name of a download URL, ignoring any query.
pub(super) fn url_file_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let name = path.rsplit('/').next().unwrap_or_default();
    let safe = !name.is_empty()
        && name != "."
        && name != ".."
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    if safe { name.to_string() } else { "update-package".to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"{
        "version": "v0.3.0",
        "notes": "Fixes\n- a bug",
        "pub_date": "2026-11-06T00:00:00Z",
        "assets": {
            "macos-aarch64": {"url": "https://example.com/a.zip", "sha256": "AB0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcd", "size": 10},
            "freebsd-x86_64": {"url": "ftp://example.com/a.zip", "sha256": "ab0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcd", "size": 10},
            "windows-x86_64": {"url": "https://example.com/a.zip", "sha256": "not-hex", "size": 10}
        }
    }"#;

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("v1.0.0", "0.99.99"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(is_newer("1.0.0", "1.0.0-beta.2"));
        assert!(is_newer("1.0.0-beta.11", "1.0.0-beta.2"));
        assert!(is_newer("1.0.0-beta", "1.0.0-alpha.1"));
        assert!(is_newer("1.0.0-alpha.1", "1.0.0-alpha"));
        assert!(!is_newer("1.0.0", "1.0.0"));
        assert!(!is_newer("1.0.0+build.5", "1.0.0"));
        assert!(!is_newer("1.0.0-rc.1", "1.0.0"));
        assert!(!is_newer("0.9.9", "1.0.0"));
        assert!(!is_newer("1.0", "0.1.0"));
        assert!(!is_newer("1.0.0.1", "0.1.0"));
        assert!(!is_newer("1.0.0-", "0.1.0"));
        assert!(!is_newer("latest", "0.1.0"));
        assert_eq!(parse_version("v1.2.3-rc.1+x"), Some(([1, 2, 3], Some("rc.1"))));
    }

    #[test]
    fn only_stable_to_pre_release_confirms() {
        assert!(needs_confirm("0.0.2", "0.0.3-beta.1"));
        assert!(!needs_confirm("0.0.3-beta.1", "0.0.3-beta.2"));
        assert!(!needs_confirm("0.0.3-beta.1", "0.0.3"));
        assert!(!needs_confirm("0.0.2", "0.0.3"));
        assert!(!needs_confirm("latest", "0.0.3-beta.1"));
        assert!(!needs_confirm("0.0.2", "latest"));
    }

    #[test]
    fn newest_release_includes_pre_releases_and_skips_drafts() {
        let entries: Vec<ReleaseEntry> = serde_json::from_str(
            r#"[
              {"tag_name": "v0.0.2", "html_url": "https://x/0.0.2",
               "assets": [{"name": "latest.json", "browser_download_url": "https://x/0.0.2.json"}]},
              {"tag_name": "v0.0.3-beta.4", "html_url": "https://x/b4",
               "assets": [{"name": "latest.json", "browser_download_url": "https://x/b4.json"}]},
              {"tag_name": "v0.0.3-beta.5", "html_url": "https://x/b5",
               "assets": [{"name": "latest.json", "browser_download_url": "https://x/b5.json"}]},
              {"tag_name": "v0.0.4-beta.1", "html_url": "https://x/draft", "draft": true,
               "assets": [{"name": "latest.json", "browser_download_url": "https://x/draft.json"}]},
              {"tag_name": "v0.0.9", "html_url": "https://x/no-manifest", "assets": []},
              {"tag_name": "next", "html_url": "https://x/bad-tag",
               "assets": [{"name": "latest.json", "browser_download_url": "https://x/bad.json"}]}
            ]"#,
        )
        .unwrap();
        let source = newest_release(&entries).unwrap();
        assert_eq!(source.manifest_url, "https://x/b5.json");
        assert_eq!(source.page_url, "https://x/b5");
        assert!(newest_release(&[]).is_none());
    }

    #[test]
    fn newest_release_prefers_a_stable_above_older_betas() {
        let entries: Vec<ReleaseEntry> = serde_json::from_str(
            r#"[
              {"tag_name": "v0.0.3-beta.4", "html_url": "https://x/b4",
               "assets": [{"name": "latest.json", "browser_download_url": "https://x/b4.json"}]},
              {"tag_name": "v0.0.3", "html_url": "https://x/0.0.3",
               "assets": [{"name": "latest.json", "browser_download_url": "https://x/0.0.3.json"}]}
            ]"#,
        )
        .unwrap();
        let source = newest_release(&entries).unwrap();
        assert_eq!(source.manifest_url, "https://x/0.0.3.json");
    }

    #[test]
    fn platform_key_matches_release_assets() {
        let key = platform_key();
        let expected = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            "macos-aarch64"
        } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
            "macos-x86_64"
        } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            "windows-x86_64"
        } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
            "windows-aarch64"
        } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            "linux-x86_64"
        } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
            "linux-aarch64"
        } else {
            return;
        };
        assert_eq!(key, expected);
    }

    #[test]
    fn parses_manifest_and_selects_assets() {
        let manifest = parse_manifest(MANIFEST).unwrap();
        assert_eq!(manifest.version, "v0.3.0");
        let asset = select_asset(&manifest, "macos-aarch64").unwrap();
        assert_eq!((asset.url.as_str(), asset.size), ("https://example.com/a.zip", 10));
        assert_eq!(select_asset(&manifest, "freebsd-x86_64"), None);
        assert_eq!(select_asset(&manifest, "windows-x86_64"), None);
        assert_eq!(select_asset(&manifest, "windows-aarch64"), None);

        let release = evaluate(parse_manifest(MANIFEST).unwrap(), "0.2.9", "macos-aarch64").unwrap();
        assert_eq!((release.version.as_str(), release.notes.as_str()), ("0.3.0", "Fixes\n- a bug"));
        assert!(release.asset.is_some());
        assert!(evaluate(parse_manifest(MANIFEST).unwrap(), "0.2.9", "freebsd-aarch64").unwrap().asset.is_none());
        assert!(evaluate(parse_manifest(MANIFEST).unwrap(), "0.3.0", "macos-aarch64").is_none());

        assert!(parse_manifest(r#"{"version": "next"}"#).is_err());
        assert!(parse_manifest("<html>").is_err());
        let minimal = parse_manifest(r#"{"version": "1.0.0"}"#).unwrap();
        assert!(minimal.assets.is_empty() && minimal.notes.is_empty());
    }

    #[test]
    fn detects_placeholder_repository() {
        assert_eq!(parse_repo("https://github.com/OWNER/SwitchHostsLite"), None);
        assert_eq!(
            parse_repo("https://github.com/jarven/SwitchHostsLite"),
            Some("jarven/SwitchHostsLite".into())
        );
        assert_eq!(parse_repo("https://github.com/a-b/c.d.git/"), Some("a-b/c.d".into()));
        assert_eq!(parse_repo("jarven/SwitchHostsLite"), Some("jarven/SwitchHostsLite".into()));
        assert_eq!(parse_repo("https://gitlab.com/a/b"), None);
        assert_eq!(parse_repo("https://github.com/a/b/tree/main"), None);
        assert_eq!(parse_repo(""), None);
        assert_eq!(
            repo().is_some(),
            !env!("CARGO_PKG_REPOSITORY").contains("/OWNER/") || option_env!("SHL_UPDATE_REPO").is_some()
        );
    }

    #[test]
    fn macos_prefers_the_disk_image() {
        let dmg = "\"macos-aarch64-dmg\": {\"url\": \"https://example.com/a.dmg\", \
                   \"sha256\": \"ab0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcd\", \"size\": 11},";
        let text = MANIFEST.replace("\"macos-aarch64\":", &format!("{dmg}\n            \"macos-aarch64\":"));
        let manifest = parse_manifest(&text).unwrap();
        let asset = update_asset(&manifest, "macos-aarch64").unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(asset.url, "https://example.com/a.dmg");
        } else {
            assert_eq!(asset.url, "https://example.com/a.zip");
        }
        let old = parse_manifest(MANIFEST).unwrap();
        assert_eq!(update_asset(&old, "macos-aarch64").unwrap().url, "https://example.com/a.zip");
    }

    #[test]
    fn reads_the_web_fallback_source() {
        let feed = r#"<feed><entry><link rel="alternate" href="https://github.com/o/r/releases/tag/v0.0.3-beta.5"/></entry><entry><link href="https://github.com/o/r/releases/tag/v0.0.2"/></entry><entry><link href="https://github.com/other/repo/releases/tag/v99.0.0"/></entry><entry><link href="https://github.com/o/r/releases/tag/notes"/></entry></feed>"#;
        let tags = atom_tags(feed, "o/r");
        assert_eq!(tags, vec!["v0.0.3-beta.5".to_string(), "v0.0.2".to_string()]);
        assert_eq!(newest_tag(&tags).unwrap().as_str(), "v0.0.3-beta.5");
        assert_eq!(newest_tag(&[]), None);

        let html = r#"<a href="/o/r/releases/download/v0.0.3-beta.5/latest.json">latest.json</a><a href="/o/r/releases/download/v0.0.3-beta.5/app.zip">zip</a>"#;
        let expected = "https://github.com/o/r/releases/download/v0.0.3-beta.5/latest.json";
        assert_eq!(expanded_manifest_url(html, "v0.0.3-beta.5").unwrap(), expected);
        let absolute = html.replace("href=\"/o/", "href=\"https://github.com/o/");
        assert_eq!(expanded_manifest_url(&absolute, "v0.0.3-beta.5").unwrap(), expected);
        let foreign = html.replace("href=\"/o/", "href=\"https://evil.com/o/");
        assert_eq!(expanded_manifest_url(&foreign, "v0.0.3-beta.5"), None);
        assert_eq!(expanded_manifest_url(html, "v9.9.9"), None);
    }

    #[test]
    fn small_helpers() {
        assert_eq!(truncate_notes("abcdef", 3), "abc…");
        assert_eq!(truncate_notes("说明文字", 10), "说明文字");
        assert_eq!(truncate_notes("说明文字", 2), "说明…");
        assert!(due(None, 100));
        assert!(!due(Some(100), 100 + CHECK_INTERVAL_SECS - 1));
        assert!(due(Some(100), 100 + CHECK_INTERVAL_SECS));
        assert!(due(Some(200), 100));
        assert_eq!(url_file_name("https://x/y/App-1.0-macos.zip?a=b"), "App-1.0-macos.zip");
        assert_eq!(url_file_name("https://x/y/../"), "update-package");
        assert_eq!(url_file_name("https://x/y/.."), "update-package");
        assert_eq!(url_file_name("https://x/y/."), "update-package");
        assert_eq!(parse_version("1.2.3-../../evil"), None);
        assert!(is_trusted_release_page_url("https://github.com/jarven97/SwitchHostsLite/releases/tag/v1.0.0"));
        assert!(!is_trusted_release_page_url("javascript:alert(1)"));
        assert!(!is_trusted_release_page_url("file:///etc/passwd"));
    }
}
