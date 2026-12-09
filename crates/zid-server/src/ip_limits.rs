//! Per-client-IP limits on anonymous endpoints that write rows or send email.
//!
//! The in-memory limit in [`crate::middleware::rate_limit_middleware`] does
//! not survive serverless cold starts or span instances, so these windows are
//! kept in shared storage ([`zid_policy::IpLimiter`]). Endpoints of one class
//! share a window. IPv6 clients are counted per /64, the block one client
//! usually controls. The answer to a limited request depends on the IP only,
//! never on an account.

use axum::{
    body::Body,
    extract::{ConnectInfo, MatchedPath, State},
    http::{Method, Request},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use zid_policy::{IpAdmission, IpLimit, IpLimiter};

use crate::error::ApiError;
use crate::request_context::ClientIpSource;
use crate::state::AppState;

const FIVE_MINUTES: u64 = 5 * 60;
const ONE_HOUR: u64 = 60 * 60;

/// A class of limited endpoints and its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LimitedEndpoint {
    pub(crate) class: &'static str,
    pub(crate) limit: IpLimit,
}

const EMAIL_LOGIN: LimitedEndpoint = endpoint("email_login", 20, FIVE_MINUTES);
const OAUTH_INITIATE: LimitedEndpoint = endpoint("oauth_initiate", 20, FIVE_MINUTES);
const MACHINE_CHALLENGE: LimitedEndpoint = endpoint("machine_challenge", 60, FIVE_MINUTES);
const WALLET_NONCE: LimitedEndpoint = endpoint("wallet_nonce", 20, FIVE_MINUTES);
const EMAIL_SEND: LimitedEndpoint = endpoint("email_send", 5, ONE_HOUR);
/// Email sign-up (init and finish, so about ten sign-ups) and self-custody
/// identity creation: each writes rows, and email sign-up sends an email.
const SIGN_UP: LimitedEndpoint = endpoint("sign_up", 20, ONE_HOUR);

const fn endpoint(class: &'static str, max_requests: u32, window_secs: u64) -> LimitedEndpoint {
    LimitedEndpoint {
        class,
        limit: IpLimit {
            max_requests,
            window_secs,
        },
    }
}

/// The limit of a route (as registered, e.g. `/v1/auth/oauth/:provider`).
pub(crate) fn limited_endpoint(method: &Method, route: &str) -> Option<LimitedEndpoint> {
    let endpoint = match route {
        "/v1/auth/login/email/init" => EMAIL_LOGIN,
        "/v1/auth/oauth/:provider" | "/v1/identity/oauth/:provider" => OAUTH_INITIATE,
        "/v1/auth/challenge" => MACHINE_CHALLENGE,
        "/v1/auth/wallet/nonce" | "/v1/identity/wallet/challenge" => WALLET_NONCE,
        "/v1/auth/email/verify/resend" | "/v1/auth/password/reset/request" => EMAIL_SEND,
        "/v1/identity/email/register/init"
        | "/v1/identity/email/register/finish"
        | "/v1/identity" => SIGN_UP,
        _ => return None,
    };
    let expected = if endpoint == MACHINE_CHALLENGE || route == "/v1/auth/oauth/:provider" {
        Method::GET
    } else {
        Method::POST
    };
    (method == expected).then_some(endpoint)
}

/// The key a client IP is counted under: the address, or its /64 for IPv6.
pub(crate) fn client_bucket(ip: &str) -> String {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) if v6.to_ipv4_mapped().is_none() => {
            let prefix = u128::from(v6) & !((1u128 << 64) - 1);
            format!("{}/64", Ipv6Addr::from(prefix))
        }
        Ok(IpAddr::V6(v6)) => v6.to_canonical().to_string(),
        Ok(ip) => ip.to_string(),
        Err(_) => ip.to_string(),
    }
}

/// Route layer enforcing [`limited_endpoint`] limits; other routes pass.
///
/// Fails closed: a storage error refuses the request.
pub async fn anonymous_endpoint_limit_middleware(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let route = req.extensions().get::<MatchedPath>().map(|p| p.as_str());
    let Some(endpoint) = route.and_then(|route| limited_endpoint(req.method(), route)) else {
        return next.run(req).await;
    };
    let direct_ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    let ip = ClientIpSource::from_config(&state.config).resolve(req.headers(), direct_ip);
    let now = zid_crypto::current_timestamp();
    let admission = IpLimiter::new(state.storage.as_ref())
        .admit(endpoint.class, &client_bucket(&ip), endpoint.limit, now)
        .await;
    match admission {
        Ok(IpAdmission::Allowed { .. }) => next.run(req).await,
        Ok(IpAdmission::Limited { retry_after_secs }) => {
            tracing::warn!(
                ip_pseudonym = %state.log_pseudonyms.ip(&ip),
                class = endpoint.class,
                "Per-IP endpoint limit exceeded"
            );
            ApiError::RateLimited { retry_after_secs }.into_response()
        }
        Err(zid_policy::PolicyError::RateLimitExceeded(_)) => ApiError::RateLimited {
            retry_after_secs: 1,
        }
        .into_response(),
        Err(e) => {
            ApiError::Internal(anyhow::anyhow!("per-IP limit check failed: {e}")).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listed_routes_are_limited_on_their_method_only() {
        let cases = [
            (Method::POST, "/v1/auth/login/email/init", Some(EMAIL_LOGIN)),
            (
                Method::GET,
                "/v1/auth/oauth/:provider",
                Some(OAUTH_INITIATE),
            ),
            (
                Method::POST,
                "/v1/identity/oauth/:provider",
                Some(OAUTH_INITIATE),
            ),
            (Method::GET, "/v1/auth/challenge", Some(MACHINE_CHALLENGE)),
            (Method::POST, "/v1/auth/wallet/nonce", Some(WALLET_NONCE)),
            (
                Method::POST,
                "/v1/identity/wallet/challenge",
                Some(WALLET_NONCE),
            ),
            (
                Method::POST,
                "/v1/auth/email/verify/resend",
                Some(EMAIL_SEND),
            ),
            (
                Method::POST,
                "/v1/auth/password/reset/request",
                Some(EMAIL_SEND),
            ),
            (
                Method::POST,
                "/v1/identity/email/register/init",
                Some(SIGN_UP),
            ),
            (
                Method::POST,
                "/v1/identity/email/register/finish",
                Some(SIGN_UP),
            ),
            (Method::POST, "/v1/identity", Some(SIGN_UP)),
            (Method::GET, "/v1/identity", None),
            (Method::GET, "/v1/auth/login/email/init", None),
            (Method::POST, "/v1/auth/login/email/finish", None),
            (Method::POST, "/v1/auth/oauth/:provider/callback", None),
            (Method::GET, "/health", None),
        ];
        for (method, route, expected) in cases {
            assert_eq!(
                limited_endpoint(&method, route),
                expected,
                "{method} {route}"
            );
        }
    }

    #[test]
    fn ipv6_clients_share_their_64_and_ipv4_is_kept() {
        assert_eq!(client_bucket("203.0.113.7"), "203.0.113.7");
        assert_eq!(client_bucket("2001:db8:1:2:aaaa::1"), "2001:db8:1:2::/64");
        assert_eq!(
            client_bucket("2001:db8:1:2:bbbb::9"),
            client_bucket("2001:db8:1:2:aaaa::1")
        );
        assert_eq!(client_bucket("::ffff:203.0.113.7"), "203.0.113.7");
        assert_eq!(client_bucket("unknown"), "unknown");
    }
}
