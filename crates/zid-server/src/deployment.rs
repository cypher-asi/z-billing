//! Settings that differ between hosting environments.
//!
//! zid-server runs self-hosted, embedded in the desktop app, and on Vercel
//! (container runtime, see `vercel.json`). Vercel needs two safety defaults:
//!
//! - `INTEGRATIONS_ENABLED` (`true`/`false`): the integrations endpoints
//!   (`POST /v1/integrations/register`, `GET /v1/events/stream`) authenticate
//!   callers by `X-Client-Cert*` headers that a TLS-terminating proxy is meant
//!   to set. Vercel does no mTLS and passes those headers through, so anyone
//!   could forge them. Default: off when `VERCEL` is set, on otherwise.
//! - `CLIENT_IP_HEADER`: a request header holding the real client IP, used for
//!   rate limiting and logs. Default: `x-vercel-forwarded-for` when `VERCEL` is
//!   set, none otherwise; `none` turns it off. Vercel overwrites this header on
//!   every request, so clients cannot spoof it there. `TRUSTED_PROXIES` cannot
//!   be used on Vercel because its proxy addresses are not fixed.
//!
//! Only set `CLIENT_IP_HEADER` behind a proxy that overwrites that header:
//! otherwise clients choose their own rate-limit key.
//!
//! Vercel sets `VERCEL=1` at build and run time as long as the project exposes
//! system environment variables (the default).

use anyhow::{bail, Context, Result};
use axum::http::HeaderName;

/// Header Vercel fills with the client IP; clients cannot override it.
pub const VERCEL_CLIENT_IP_HEADER: &str = "x-vercel-forwarded-for";

/// Environment-dependent switches, read once at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentConfig {
    /// Serve the integrations endpoints. See the module docs.
    pub integrations_enabled: bool,
    /// Header whose first value is the client IP, if a proxy sets it.
    pub client_ip_header: Option<HeaderName>,
}

impl DeploymentConfig {
    /// Self-hosted and desktop defaults: integrations on, client IP from the
    /// connection (or `TRUSTED_PROXIES`).
    pub fn self_hosted() -> Self {
        Self {
            integrations_enabled: true,
            client_ip_header: None,
        }
    }

    /// Read `VERCEL`, `INTEGRATIONS_ENABLED` and `CLIENT_IP_HEADER`.
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let on_vercel = lookup("VERCEL").is_some_and(|v| !v.is_empty());
        let integrations_enabled = match lookup("INTEGRATIONS_ENABLED") {
            Some(raw) => parse_bool("INTEGRATIONS_ENABLED", &raw)?,
            None => !on_vercel,
        };
        let client_ip_header = match lookup("CLIENT_IP_HEADER") {
            Some(raw) => parse_header_name(&raw)?,
            None if on_vercel => Some(HeaderName::from_static(VERCEL_CLIENT_IP_HEADER)),
            None => None,
        };
        Ok(Self {
            integrations_enabled,
            client_ip_header,
        })
    }
}

fn parse_bool(name: &str, raw: &str) -> Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => bail!("Invalid {name}: {raw} (expected true or false)"),
    }
}

fn parse_header_name(raw: &str) -> Result<Option<HeaderName>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    HeaderName::try_from(trimmed)
        .map(Some)
        .with_context(|| format!("Invalid CLIENT_IP_HEADER: {trimmed}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn load(vars: &[(&str, &str)]) -> Result<DeploymentConfig> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        DeploymentConfig::from_lookup(|name| vars.get(name).cloned())
    }

    /// (environment, integrations enabled, client IP header)
    type DeploymentCase = (
        &'static [(&'static str, &'static str)],
        bool,
        Option<HeaderName>,
    );

    fn header(name: &'static str) -> Option<HeaderName> {
        Some(HeaderName::from_static(name))
    }

    #[test]
    fn defaults_depend_on_vercel() {
        let cases: [DeploymentCase; 6] = [
            (&[], true, None),
            (&[("VERCEL", "")], true, None),
            (&[("VERCEL", "1")], false, header(VERCEL_CLIENT_IP_HEADER)),
            (
                &[("VERCEL", "1"), ("INTEGRATIONS_ENABLED", "true")],
                true,
                header(VERCEL_CLIENT_IP_HEADER),
            ),
            (
                &[("VERCEL", "1"), ("CLIENT_IP_HEADER", "none")],
                false,
                None,
            ),
            (
                &[
                    ("INTEGRATIONS_ENABLED", "off"),
                    ("CLIENT_IP_HEADER", "X-Real-IP"),
                ],
                false,
                header("x-real-ip"),
            ),
        ];
        for (vars, integrations_enabled, client_ip_header) in cases {
            let expected = DeploymentConfig {
                integrations_enabled,
                client_ip_header,
            };
            assert_eq!(load(vars).unwrap(), expected, "vars={vars:?}");
        }
    }

    #[test]
    fn rejects_invalid_values() {
        assert!(load(&[("INTEGRATIONS_ENABLED", "maybe")]).is_err());
        assert!(load(&[("CLIENT_IP_HEADER", "bad header")]).is_err());
    }

    #[test]
    fn self_hosted_matches_unset_environment() {
        assert_eq!(load(&[]).unwrap(), DeploymentConfig::self_hosted());
    }
}
