//! Remote hosts: fetch a hosts file over HTTP(S) and refresh it on the
//! interval the item carries, following SwitchHosts' remote entries.

use std::borrow::Cow;
use std::io::Read as _;
use std::time::Duration;

use anyhow::Result;
use rust_i18n::t;

use crate::hosts;
use crate::i18n::Localize as _;

/// Refresh intervals in seconds, as in SwitchHosts' edit dialog; 0 is manual.
pub const INTERVALS: [u64; 7] = [0, 60, 300, 900, 3600, 86400, 604800];
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BYTES: u64 = 4 << 20;

/// Whether `url` is an absolute HTTP(S) URL the fetch channel accepts.
pub fn valid_url(url: &str) -> bool {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let rest = if url.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://")) {
        &url[7..]
    } else if url.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")) {
        &url[8..]
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = match authority.rsplit_once('@') {
        Some((userinfo, hp)) if !userinfo.is_empty() => hp,
        Some(_) => return false,
        None => authority,
    };
    let host = if let Some(after_open) = host_port.strip_prefix('[') {
        let Some((addr, after_close)) = after_open.split_once(']') else {
            return false;
        };
        if !valid_port_suffix(after_close) {
            return false;
        }
        return !addr.is_empty() && addr.parse::<std::net::Ipv6Addr>().is_ok();
    } else if let Some((h, port_str)) = host_port.split_once(':') {
        if !port_str.parse::<u16>().is_ok_and(|p| p != 0) {
            return false;
        }
        h
    } else {
        host_port
    };
    !host.is_empty()
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

fn valid_port_suffix(suffix: &str) -> bool {
    if suffix.is_empty() {
        return true;
    }
    suffix
        .strip_prefix(':')
        .is_some_and(|port| port.parse::<u16>().is_ok_and(|p| p != 0))
}

pub fn interval_label(secs: u64) -> Cow<'static, str> {
    match secs {
        0 => t!("refresh_never"),
        60 => t!("refresh_1m"),
        300 => t!("refresh_5m"),
        900 => t!("refresh_15m"),
        3600 => t!("refresh_1h"),
        86400 => t!("refresh_1d"),
        604800 => t!("refresh_1w"),
        _ => t!("refresh_secs", count = secs),
    }
}

/// Download the hosts text, normalized like every other content in the app.
pub fn fetch(url: &str) -> Result<String> {
    let mut body = crate::http::get(url, FETCH_TIMEOUT, MAX_BYTES).localize("err_remote_fetch")?;
    let mut text = String::new();
    body.read_to_string(&mut text).localize("err_remote_fetch")?;
    body.finish().localize("err_remote_fetch")?;
    Ok(hosts::normalize(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_validation() {
        for url in [
            "https://example.com/hosts",
            "HTTPS://example.com/hosts",
            "http://a/b?c",
            "https://host:8080/x#y",
            "https://[::1]:8443/hosts",
            "https://user:pass@example.com/hosts",
        ] {
            assert!(valid_url(url), "{url}");
        }
        for url in [
            "",
            "example.com/hosts",
            "ftp://a/b",
            "https://",
            "http:///x",
            "file:///etc/hosts",
            "https://example.com /hosts",
            "https://example.com\n/hosts",
            "https://example.com:",
            "https://example.com:0/x",
            "https://@example.com/x",
            "https://[::1/x",
            "https://example..com/x",
        ] {
            assert!(!valid_url(url), "{url}");
        }
    }

    #[test]
    fn intervals_match_upstream() {
        assert_eq!(INTERVALS, [0, 60, 300, 900, 3600, 86400, 604800]);
        assert_eq!(interval_label(0), t!("refresh_never"));
        assert_eq!(interval_label(60), t!("refresh_1m"));
        assert_eq!(interval_label(300), t!("refresh_5m"));
        assert_eq!(interval_label(900), t!("refresh_15m"));
        assert_eq!(interval_label(3600), t!("refresh_1h"));
        assert_eq!(interval_label(86400), t!("refresh_1d"));
        assert_eq!(interval_label(604800), t!("refresh_1w"));
        assert_eq!(interval_label(123), t!("refresh_secs", count = 123));
    }
}