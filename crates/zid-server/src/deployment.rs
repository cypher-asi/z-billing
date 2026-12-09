//! Settings that differ between hosting environments.
//!
//! zid-server runs self-hosted, embedded in the desktop app, and on Vercel
//! (container runtime, see `vercel.json`).
//!
//! - `INTEGRATIONS_ENABLED` (`true`/`false`, default `true`): serve the
//!   integrations endpoints. Integration services authenticate with API keys
//!   issued by an admin (no client certificates, which Vercel cannot check),
//!   so they are safe on every host; the flag remains as an opt-out.
//! - `CLIENT_IP_HEADER`: a request header holding the real client IP, used for
//!   rate limiting and logs. Default: `x-vercel-forwarded-for` when `VERCEL` is
//!   set, none otherwise; `none` turns it off. Vercel overwrites this header on
//!   every request, so clients cannot spoof it there. `TRUSTED_PROXIES` cannot
//!   be used on Vercel because its proxy addresses are not fixed.
//! - `WEBHOOK_ALLOW_HTTP_LOOPBACK` (default `false`): accept `http://` webhook
//!   URLs on loopback hosts, for a local proof's webhook sink. Refused when
//!   `VERCEL` is set.
//! - `ADMIN_IDENTITY_IDS` (comma-separated identity UUIDs, default none) and
//!   `ADMIN_MAX_AUTH_AGE_SECS` (default 300): who may call `/v1/admin/*`, see
//!   [`AdminConfig`]. With no admins every admin route answers 403.
//!
//! Only set `CLIENT_IP_HEADER` behind a proxy that overwrites that header:
//! otherwise clients choose their own rate-limit key.
//!
//! Vercel sets `VERCEL=1` at build and run time as long as the project exposes
//! system environment variables (the default).

use anyhow::{bail, Context, Result};
use axum::http::HeaderName;
use uuid::Uuid;

/// Header Vercel fills with the client IP; clients cannot override it.
pub const VERCEL_CLIENT_IP_HEADER: &str = "x-vercel-forwarded-for";

/// Environment-dependent switches, read once at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentConfig {
    /// Serve the integrations endpoints. See the module docs.
    pub integrations_enabled: bool,
    /// Header whose first value is the client IP, if a proxy sets it.
    pub client_ip_header: Option<HeaderName>,
    /// Who may use the admin routes.
    pub admin: AdminConfig,
    /// Accept `http://` webhook URLs on loopback hosts
    /// (`WEBHOOK_ALLOW_HTTP_LOOPBACK`, local proofs only; refused on Vercel).
    pub webhook_allow_http_loopback: bool,
}

/// Admin authorization: an allowlist of identities, checked on a normal
/// session token (see `crate::extractors::AdminUser`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminConfig {
    /// Identities allowed to call admin routes (`ADMIN_IDENTITY_IDS`).
    pub identity_ids: Vec<Uuid>,
    /// How recently the admin's session must have signed in
    /// (`ADMIN_MAX_AUTH_AGE_SECS`).
    pub max_auth_age_secs: u64,
}

/// Default of `ADMIN_MAX_AUTH_AGE_SECS`.
pub const DEFAULT_ADMIN_MAX_AUTH_AGE_SECS: u64 = 300;

impl Default for AdminConfig {
    fn default() -> Self {
        Self {
            identity_ids: Vec::new(),
            max_auth_age_secs: DEFAULT_ADMIN_MAX_AUTH_AGE_SECS,
        }
    }
}

impl AdminConfig {
    fn from_lookup(lookup: &impl Fn(&str) -> Option<String>) -> Result<Self> {
        let mut identity_ids = Vec::new();
        for raw in lookup("ADMIN_IDENTITY_IDS").unwrap_or_default().split(',') {
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let id = Uuid::parse_str(raw)
                .with_context(|| format!("Invalid identity id in ADMIN_IDENTITY_IDS: {raw}"))?;
            identity_ids.push(id);
        }
        let max_auth_age_secs = match lookup("ADMIN_MAX_AUTH_AGE_SECS") {
            Some(raw) => raw
                .trim()
                .parse()
                .with_context(|| format!("Invalid ADMIN_MAX_AUTH_AGE_SECS: {raw}"))?,
            None => DEFAULT_ADMIN_MAX_AUTH_AGE_SECS,
        };
        Ok(Self {
            identity_ids,
            max_auth_age_secs,
        })
    }

    /// Whether `identity_id` is on the allowlist.
    pub fn is_admin(&self, identity_id: Uuid) -> bool {
        self.identity_ids.contains(&identity_id)
    }
}

impl DeploymentConfig {
    /// Self-hosted and desktop defaults: integrations on, client IP from the
    /// connection (or `TRUSTED_PROXIES`), no admins.
    pub fn self_hosted() -> Self {
        Self {
            integrations_enabled: true,
            client_ip_header: None,
            admin: AdminConfig::default(),
            webhook_allow_http_loopback: false,
        }
    }

    /// Read `VERCEL`, `INTEGRATIONS_ENABLED`, `CLIENT_IP_HEADER` and the
    /// admin variables.
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let on_vercel = lookup("VERCEL").is_some_and(|v| !v.is_empty());
        let integrations_enabled = match lookup("INTEGRATIONS_ENABLED") {
            Some(raw) => parse_bool("INTEGRATIONS_ENABLED", &raw)?,
            None => true,
        };
        let client_ip_header = match lookup("CLIENT_IP_HEADER") {
            Some(raw) => parse_header_name(&raw)?,
            None if on_vercel => Some(HeaderName::from_static(VERCEL_CLIENT_IP_HEADER)),
            None => None,
        };
        let webhook_allow_http_loopback = match lookup("WEBHOOK_ALLOW_HTTP_LOOPBACK") {
            Some(raw) => parse_bool("WEBHOOK_ALLOW_HTTP_LOOPBACK", &raw)?,
            None => false,
        };
        if webhook_allow_http_loopback && on_vercel {
            bail!(
                "WEBHOOK_ALLOW_HTTP_LOOPBACK is for local proofs and is refused when VERCEL is set"
            );
        }
        Ok(Self {
            integrations_enabled,
            client_ip_header,
            admin: AdminConfig::from_lookup(&lookup)?,
            webhook_allow_http_loopback,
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
            (&[("VERCEL", "1")], true, header(VERCEL_CLIENT_IP_HEADER)),
            (
                &[("VERCEL", "1"), ("INTEGRATIONS_ENABLED", "false")],
                false,
                header(VERCEL_CLIENT_IP_HEADER),
            ),
            (&[("VERCEL", "1"), ("CLIENT_IP_HEADER", "none")], true, None),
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
                admin: AdminConfig::default(),
                webhook_allow_http_loopback: false,
            };
            assert_eq!(load(vars).unwrap(), expected, "vars={vars:?}");
        }
    }

    #[test]
    fn rejects_invalid_values() {
        assert!(load(&[("INTEGRATIONS_ENABLED", "maybe")]).is_err());
        assert!(load(&[("CLIENT_IP_HEADER", "bad header")]).is_err());
        assert!(load(&[("ADMIN_IDENTITY_IDS", "not-a-uuid")]).is_err());
        assert!(load(&[("ADMIN_MAX_AUTH_AGE_SECS", "-1")]).is_err());
        let loopback = ("WEBHOOK_ALLOW_HTTP_LOOPBACK", "true");
        assert!(load(&[loopback, ("VERCEL", "1")]).is_err());
        assert!(load(&[loopback]).unwrap().webhook_allow_http_loopback);
    }

    #[test]
    fn admin_allowlist_is_read() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let ids = format!(" {a}, ,{b} ");
        let vars = [
            ("ADMIN_IDENTITY_IDS", ids.as_str()),
            ("ADMIN_MAX_AUTH_AGE_SECS", "60"),
        ];
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let config = DeploymentConfig::from_lookup(|name| vars.get(name).cloned()).unwrap();
        assert_eq!(config.admin.identity_ids, vec![a, b]);
        assert_eq!(config.admin.max_auth_age_secs, 60);
        assert!(config.admin.is_admin(b));
        assert!(!config.admin.is_admin(Uuid::new_v4()));
        assert!(!DeploymentConfig::self_hosted().admin.is_admin(a));
    }

    #[test]
    fn self_hosted_matches_unset_environment() {
        assert_eq!(load(&[]).unwrap(), DeploymentConfig::self_hosted());
    }
}
