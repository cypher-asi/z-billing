//! The `__Host-zpay-sign-in` cookie: `<state>.<verifier>`, ten minutes.
//!
//! It is `HttpOnly`, `Secure` and `SameSite=Lax` (the callback is a top-level
//! navigation from zauth, which `Strict` would not carry). The `__Host-`
//! prefix pins it to this origin with `Path=/`.

use axum::http::{header, HeaderMap, HeaderValue};

use super::pkce::Attempt;

/// Cookie name.
pub(crate) const STATE_COOKIE: &str = "__Host-zpay-sign-in";

/// `Set-Cookie` value storing `attempt`.
pub(crate) fn set_value(attempt: &Attempt) -> Option<HeaderValue> {
    let value = format!(
        "{STATE_COOKIE}={}.{}; Path=/; Max-Age=600; HttpOnly; Secure; SameSite=Lax",
        attempt.state, attempt.verifier
    );
    HeaderValue::from_str(&value).ok()
}

/// `Set-Cookie` value removing the cookie.
pub(crate) fn clear_value() -> HeaderValue {
    HeaderValue::from_static(
        "__Host-zpay-sign-in=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax",
    )
}

/// The attempt in the request's state cookie. `None` unless exactly one such
/// cookie is present and well formed.
pub(crate) fn read(headers: &HeaderMap) -> Option<Attempt> {
    let mut values = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(name, _)| *name == STATE_COOKIE)
        .map(|(_, value)| value);
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let (state, verifier) = value.split_once('.')?;
    Attempt::from_parts(state, verifier)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(cookies: &[&str]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for cookie in cookies {
            map.append(header::COOKIE, cookie.parse().unwrap());
        }
        map
    }

    #[test]
    fn set_and_read_round_trip() {
        let attempt = Attempt::generate().unwrap();
        let set = set_value(&attempt).unwrap();
        let set = set.to_str().unwrap();
        assert!(set.ends_with("; Path=/; Max-Age=600; HttpOnly; Secure; SameSite=Lax"));
        let (pair, _) = set.split_once(';').unwrap();
        assert_eq!(read(&headers(&[&format!("a=b; {pair}")])), Some(attempt));
    }

    #[test]
    fn zero_duplicate_or_malformed_cookies_read_as_none() {
        let good = format!("{}.{}", "a".repeat(43), "b".repeat(43));
        let cookie = format!("{STATE_COOKIE}={good}");
        assert!(read(&headers(&[&cookie])).is_some());
        assert_eq!(read(&headers(&[])), None);
        assert_eq!(read(&headers(&["other=1"])), None);
        assert_eq!(read(&headers(&[&cookie, &cookie])), None);
        assert_eq!(read(&headers(&[&format!("{cookie}; {cookie}")])), None);
        assert_eq!(read(&headers(&[&format!("{STATE_COOKIE}=nodot")])), None);
        assert_eq!(read(&headers(&[&format!("{STATE_COOKIE}=a.b")])), None);
    }

    #[test]
    fn clear_value_expires_the_cookie() {
        assert_eq!(
            clear_value().to_str().unwrap(),
            "__Host-zpay-sign-in=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax"
        );
    }
}
