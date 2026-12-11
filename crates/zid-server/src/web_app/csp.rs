//! The web app's Content-Security-Policy.
//!
//! Invariants:
//! - The policy is fixed except for one optional source in `img-src`: the
//!   origin of `APP_BASE_URL`, so profile photos (absolute URLs built from
//!   that setting) load when the app is served from another address, such
//!   as a preview deployment or a local server.
//! - That source is only ever `scheme://host[:port]` with scheme `http` or
//!   `https`, a host of ASCII letters, digits, `.` and `-` (or a bracketed
//!   IPv6 address) and a numeric port. Anything else (a path is dropped,
//!   but userinfo, wildcards, quotes, `;`, `,`, whitespace or non-ASCII
//!   reject the whole URL) leaves the policy as it was without the source,
//!   so the setting can neither break nor extend the header.

use axum::http::HeaderValue;

const POLICY_BEFORE_IMAGES: &str = "default-src 'self'; \
     script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self' data:";
const POLICY_AFTER_IMAGES: &str = "; font-src 'self'; \
     connect-src 'self' https://api.pwnedpasswords.com; object-src 'none'; base-uri 'none'; \
     form-action 'self'; frame-ancestors 'none'";

/// The policy, with `image_origin` (from [`image_origin`]) added to
/// `img-src` when present.
pub(super) fn content_security_policy(image_origin: Option<&str>) -> HeaderValue {
    // Neither fallback is reachable (the origin is validated and the fixed
    // parts are tested); if one were, the result only gets stricter.
    image_origin
        .and_then(|origin| policy_with_images(&format!(" {origin}")))
        .or_else(|| policy_with_images(""))
        .unwrap_or_else(|| HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'"))
}

fn policy_with_images(extra_sources: &str) -> Option<HeaderValue> {
    let policy = format!("{POLICY_BEFORE_IMAGES}{extra_sources}{POLICY_AFTER_IMAGES}");
    HeaderValue::from_str(&policy).ok()
}

/// The origin of `base_url` as a CSP source, or `None` when it is not a
/// plain `http(s)://host[:port]` URL.
pub(super) fn image_origin(base_url: &str) -> Option<String> {
    let (scheme, rest) = base_url.trim().split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, port) = split_port(rest.get(..authority_end)?)?;
    let host = host.to_ascii_lowercase();
    if !is_valid_host(&host) {
        return None;
    }
    match port {
        Some(port) if port != default_port => Some(format!("{scheme}://{host}:{port}")),
        _ => Some(format!("{scheme}://{host}")),
    }
}

/// `host[:port]` split into host and parsed port.
fn split_port(authority: &str) -> Option<(&str, Option<u16>)> {
    let (host, digits) = match authority.rsplit_once(':') {
        // The last colon of a bare IPv6 host is inside the brackets.
        Some((host, digits)) if !digits.contains(']') => (host, digits),
        _ => return Some((authority, None)),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = digits.parse::<u16>().ok().filter(|port| *port != 0)?;
    Some((host, Some(port)))
}

fn is_valid_host(host: &str) -> bool {
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return inner.contains(':')
            && inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.');
    }
    let labels_ok = host.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    !host.is_empty() && host.len() <= 253 && labels_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_keep_only_scheme_host_and_port() {
        let cases = [
            ("https://zauth.zero.tech", "https://zauth.zero.tech"),
            ("https://zauth.zero.tech/", "https://zauth.zero.tech"),
            (
                " HTTPS://Zauth.Zero.Tech/app/?x=1#y ",
                "https://zauth.zero.tech",
            ),
            ("http://localhost:3000", "http://localhost:3000"),
            ("http://127.0.0.1:9999/path", "http://127.0.0.1:9999"),
            ("https://zauth.zero.tech:443", "https://zauth.zero.tech"),
            ("http://example.com:80", "http://example.com"),
            ("https://example.com:8443", "https://example.com:8443"),
            ("http://[::1]:3000", "http://[::1]:3000"),
            (
                "https://my-app-git-x.vercel.app",
                "https://my-app-git-x.vercel.app",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(image_origin(input).as_deref(), Some(expected), "{input}");
        }
    }

    #[test]
    fn unusual_urls_add_no_source() {
        let cases = [
            "",
            "zauth.zero.tech",
            "ftp://zauth.zero.tech",
            "javascript://x",
            "https://",
            "https://*.zero.tech",
            "https://user:pass@zauth.zero.tech",
            "https://a.com;script-src *",
            "https://a.com 'unsafe-inline'",
            "https://a.com,b.com",
            "https://a.com'",
            "https://a.com\r\nx: y",
            "https://zäuth.tech",
            "https://a..com",
            "https://-a.com",
            "https://a.com:",
            "https://a.com:0",
            "https://a.com:70000",
            "https://a.com:80x",
            "https://[::1",
            "https://[zz]",
        ];
        for input in cases {
            assert_eq!(image_origin(input), None, "{input:?}");
        }
    }

    #[test]
    fn policy_adds_the_origin_to_img_src_only() {
        let base = content_security_policy(None);
        let custom = content_security_policy(Some("https://app.example:8443"));
        let base = base.to_str().unwrap();
        let custom = custom.to_str().unwrap();
        assert!(base.contains("; img-src 'self' data:; "));
        assert!(custom.contains("; img-src 'self' data: https://app.example:8443; "));
        assert_eq!(custom.replace(" https://app.example:8443", ""), base);
    }

    #[test]
    fn default_base_url_policy_allows_the_hosted_origin() {
        let origin = image_origin("https://zauth.zero.tech");
        let policy = content_security_policy(origin.as_deref());
        assert_eq!(
            policy.to_str().unwrap(),
            "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
             img-src 'self' data: https://zauth.zero.tech; font-src 'self'; \
             connect-src 'self' https://api.pwnedpasswords.com; object-src 'none'; \
             base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
        );
    }

    #[test]
    fn policy_without_an_origin_is_the_fixed_policy() {
        assert_eq!(
            content_security_policy(None).to_str().unwrap(),
            "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
             img-src 'self' data:; font-src 'self'; \
             connect-src 'self' https://api.pwnedpasswords.com; object-src 'none'; \
             base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
        );
    }
}
