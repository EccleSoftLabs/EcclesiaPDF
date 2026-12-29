//! Centralized outbound network guard and strict loopback URL validation.
//!
//! EcclesiaPDF is offline by default (`offline_mode = true` in `settings.toml`). Every outbound
//! network feature checks this module before opening a connection. Local loopback targets
//! (`localhost`, `127.0.0.1`, `[::1]`) remain allowed so local services (such as a local Zotero
//! instance or local LLM server) work without disabling offline mode.

use nsh_core::t;

use crate::settings::{Live, Settings};

/// Validates a non-zero decimal TCP port string (rejecting signs, whitespace, and overflow).
fn is_valid_port(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|p| p > 0)
}

/// Returns `true` only when `url` is a well-formed `http://` or `https://` URL whose parsed
/// authority targets an exact loopback host (`localhost`, `127.0.0.1`, or `[::1]`) with an
/// optional valid port and no userinfo (`@`), backslashes, or control characters.
///
/// Spoofed authorities such as `http://localhost.evil.com`, `http://localhost@evil.com`,
/// `http://127.0.0.1.evil.com`, and `http://[::1].evil.com` are rejected.
#[must_use]
pub(crate) fn is_loopback_url(url: &str) -> bool {
    let trimmed = url.trim();
    let Some((scheme, after_scheme)) = trimmed.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }

    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains('\\')
        || authority
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return false;
    }

    if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, after_bracket)) = rest.split_once(']') else {
            return false;
        };
        if !after_bracket.is_empty() {
            let Some(port_str) = after_bracket.strip_prefix(':') else {
                return false;
            };
            if !is_valid_port(port_str) {
                return false;
            }
        }
        return host == "::1";
    }

    let (host, port_opt) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(port_str) = port_opt
        && !is_valid_port(port_str)
    {
        return false;
    }

    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
}

/// Pure policy check deciding whether an outbound request to `url` is permitted under `settings`.
#[must_use]
pub(crate) fn is_outbound_allowed_in(settings: &Settings, url: &str) -> bool {
    is_loopback_url(url) || crate::updater::internet_allowed_for_feature(settings)
}

/// Checks whether an outbound network request to `url` is permitted under reactive `live` settings.
///
/// Loopback URLs (`localhost`, `127.0.0.1`, `[::1]`) are always permitted; remote URLs require
/// offline mode to be disabled in Settings -> About.
///
/// # Errors
///
/// Returns a localized user-facing error message when offline mode blocks `url`.
pub(crate) fn check_outbound_allowed(live: Live, url: &str) -> Result<(), String> {
    if is_loopback_url(url) || live.read(crate::updater::internet_allowed_for_feature) {
        return Ok(());
    }
    Err(t!("network.offline_blocked"))
}

/// Checks whether an outbound network request to `url` is permitted using the shared app settings.
///
/// Use this from dialogs that do not receive a reactive [`Live`] handle.
///
/// # Errors
///
/// Returns a localized user-facing error message when offline mode blocks `url`.
pub(crate) fn check_outbound_allowed_shared(url: &str) -> Result<(), String> {
    let settings = crate::settings::shared();
    if is_outbound_allowed_in(&settings, url) {
        return Ok(());
    }
    Err(t!("network.offline_blocked"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::OFFLINE_MODE;

    #[test]
    fn loopback_urls_accept_exact_localhost_ipv4_and_ipv6() {
        for allowed in [
            "http://localhost",
            "https://localhost",
            "HTTP://LOCALHOST:11434/api/chat",
            "https://LocalHost:8443/v1?x=1#frag",
            "http://127.0.0.1",
            "http://127.0.0.1:23119/api/users/0/items",
            "https://127.0.0.1/document.pdf",
            "http://[::1]",
            "http://[::1]:8080/v1",
            "https://[::1]:443/v1?ok=1",
            "  http://localhost:8080/  ",
        ] {
            assert!(
                is_loopback_url(allowed),
                "expected loopback URL to be allowed: {allowed}"
            );
        }
    }

    #[test]
    fn loopback_urls_reject_spoofed_hosts_userinfo_and_bad_schemes() {
        for rejected in [
            "",
            "http://",
            "https://",
            "http://localhost.evil.com",
            "http://localhost.evil.com:8080/v1",
            "https://localhost.evil.com/doc.pdf",
            "http://localhost@evil.com",
            "http://user:pass@localhost:8080/v1",
            "http://127.0.0.1.evil.com",
            "http://127.0.0.1.evil.com:8080/api",
            "http://127.0.0.1@evil.com",
            "http://[::1].evil.com",
            "http://[::1]evil.com",
            "http://[::1]@evil.com",
            "http://[::1]:badport",
            "http://[::1]:0",
            "http://[::1",
            "http://localhost\\evil.com",
            "http://localhost:0",
            "http://localhost:99999",
            "http://localhost:",
            "http://localhost:+80",
            "http://localhost:80:80",
            "http://localhost.",
            "http://127.0.0.2",
            "http://0.0.0.0:8080",
            "ftp://localhost/doc.pdf",
            "file:///localhost/doc.pdf",
            "ws://localhost:8080",
            "https://api.crossref.org/works/10.1000/xyz",
            "https://translate.googleapis.com/translate_a/single",
        ] {
            assert!(
                !is_loopback_url(rejected),
                "expected non-loopback or spoofed URL to be rejected: {rejected}"
            );
        }
    }

    #[test]
    fn offline_policy_allows_loopback_and_blocks_remote_until_enabled() {
        let mut settings = Settings::default();
        // Default is offline mode enabled.
        assert!(is_outbound_allowed_in(
            &settings,
            "http://127.0.0.1:23119/api"
        ));
        assert!(is_outbound_allowed_in(&settings, "http://localhost:11434"));
        assert!(is_outbound_allowed_in(&settings, "http://[::1]:8080/v1"));
        assert!(!is_outbound_allowed_in(&settings, "https://api.zotero.org"));
        assert!(!is_outbound_allowed_in(
            &settings,
            "http://localhost.evil.com/doc.pdf"
        ));
        assert!(!is_outbound_allowed_in(
            &settings,
            "http://localhost@evil.com/doc.pdf"
        ));

        // Disabling offline mode permits remote URLs.
        settings.set_flag(OFFLINE_MODE, Some(false));
        assert!(is_outbound_allowed_in(&settings, "https://api.zotero.org"));
        assert!(is_outbound_allowed_in(
            &settings,
            "http://127.0.0.1:23119/api"
        ));
    }
}
