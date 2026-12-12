//! The services that may sign in to zauth for another service's audience
//! (`SERVICE_CLIENTS`): today aura-gateway, which calls zpay with
//! `z-billing` tokens.
//!
//! A service client is a zauth identity that belongs to a service, not a
//! person. It signs in with its machine key (`GET /v1/auth/challenge`, then
//! `POST /v1/auth/login/machine` with `"audience"`) and refreshes with
//! `POST /v1/auth/refresh`; see `docs/integration/service-clients.md`.
//!
//! Invariants:
//! - Each entry names one identity and one audience; tokens of its sessions
//!   carry that audience alone. Registered identities can never sign in as
//!   a person (no default-audience session, by any sign-in method).
//! - Client ids are `[a-z0-9-]` and unique, identities are unique, the
//!   audience is not empty and never `JWT_AUDIENCE` (a service token must
//!   not double as a full zauth token), and unknown fields are refused.
//!   Anything else stops startup.
//! - Unset or `none`, the registry is empty: no service client exists, and
//!   zauth behaves exactly as before.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use uuid::Uuid;
use zid_sessions::ServiceClientGrant;

/// Environment variable holding the registry (JSON array, or `none`).
pub const SERVICE_CLIENTS_ENV: &str = "SERVICE_CLIENTS";

/// One registered service.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceClient {
    /// `[a-z0-9-]`, for logs and operators (e.g. `aura-gateway`).
    pub client_id: String,
    /// The service's zauth identity (self-sovereign, one machine key).
    pub identity_id: Uuid,
    /// The only `aud` of its tokens (e.g. `z-billing`).
    pub audience: String,
    /// Cut the service off but keep it a service identity: no tokens, its
    /// sessions inactive, and still no person sign-in. Default `false`.
    #[serde(default)]
    pub disabled: bool,
}

/// The registry of [`ServiceClient`]s.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceClients {
    clients: Vec<ServiceClient>,
}

impl ServiceClients {
    /// A checked registry; `jwt_audience` is the server's own audience.
    pub fn new(clients: Vec<ServiceClient>, jwt_audience: &str) -> Result<Self> {
        let registry = Self { clients };
        registry.validate(jwt_audience)?;
        Ok(registry)
    }

    /// The registry from [`SERVICE_CLIENTS_ENV`].
    pub fn from_env(jwt_audience: &str) -> Result<Self> {
        let raw = std::env::var(SERVICE_CLIENTS_ENV).ok();
        Self::from_value(raw.as_deref(), jwt_audience)
    }

    /// The registry from the variable's value: unset, empty or `none` is
    /// empty, anything else a JSON array of clients.
    pub fn from_value(raw: Option<&str>, jwt_audience: &str) -> Result<Self> {
        let clients = match raw.map(str::trim) {
            None | Some("") | Some("none") => Vec::new(),
            Some(json) => serde_json::from_str(json).with_context(|| {
                format!("{SERVICE_CLIENTS_ENV} is not a JSON array of service clients")
            })?,
        };
        Self::new(clients, jwt_audience)
    }

    /// The service client of `identity_id`, if it is one.
    pub fn for_identity(&self, identity_id: Uuid) -> Option<&ServiceClient> {
        self.clients.iter().find(|c| c.identity_id == identity_id)
    }

    /// Whether no service client is registered.
    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }

    /// The grants the session service enforces.
    pub fn grants(&self) -> Vec<ServiceClientGrant> {
        self.clients
            .iter()
            .map(|client| ServiceClientGrant {
                identity_id: client.identity_id,
                audience: client.audience.clone(),
                disabled: client.disabled,
            })
            .collect()
    }

    fn validate(&self, jwt_audience: &str) -> Result<()> {
        for (index, client) in self.clients.iter().enumerate() {
            let id = &client.client_id;
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                bail!("{SERVICE_CLIENTS_ENV}: client_id {id:?} must be [a-z0-9-]");
            }
            let earlier = &self.clients[..index];
            if earlier.iter().any(|c| &c.client_id == id) {
                bail!("{SERVICE_CLIENTS_ENV}: client_id {id} is registered twice");
            }
            if client.identity_id.is_nil() {
                bail!("{SERVICE_CLIENTS_ENV}: client {id} needs an identity_id");
            }
            if earlier.iter().any(|c| c.identity_id == client.identity_id) {
                bail!(
                    "{SERVICE_CLIENTS_ENV}: client {id}: identity {} is already registered",
                    client.identity_id
                );
            }
            let audience = client.audience.trim();
            if audience.is_empty() || audience != client.audience {
                bail!("{SERVICE_CLIENTS_ENV}: client {id} needs an audience without spaces");
            }
            if client.audience == jwt_audience {
                bail!(
                    "{SERVICE_CLIENTS_ENV}: client {id} has audience {:?}, the same as \
                     JWT_AUDIENCE; its tokens would be full zauth tokens",
                    client.audience
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZERO_VAULT: &str = "zero-vault";
    const GATEWAY: &str = "6f1c0d36-6c43-4b8e-9a43-2f6c1e0b9a10";

    fn entry(client_id: &str, identity_id: &str, audience: &str) -> String {
        format!(
            r#"{{"client_id":"{client_id}","identity_id":"{identity_id}","audience":"{audience}"}}"#
        )
    }

    fn parse(raw: &str) -> Result<ServiceClients> {
        ServiceClients::from_value(Some(raw), ZERO_VAULT)
    }

    #[test]
    fn unset_empty_and_none_register_nobody() {
        for raw in [None, Some(""), Some("  "), Some("none"), Some("[]")] {
            let registry = ServiceClients::from_value(raw, ZERO_VAULT).unwrap();
            assert!(registry.is_empty(), "{raw:?}");
            assert!(registry.grants().is_empty());
        }
    }

    #[test]
    fn aura_gateway_entry_is_read() {
        let registry = parse(&format!(
            "[{}]",
            entry("aura-gateway", GATEWAY, "z-billing")
        ))
        .unwrap();
        let identity_id: Uuid = GATEWAY.parse().unwrap();
        let client = registry.for_identity(identity_id).unwrap();
        assert_eq!(client.client_id, "aura-gateway");
        assert_eq!(client.audience, "z-billing");
        assert_eq!(
            registry.grants(),
            vec![ServiceClientGrant {
                identity_id,
                audience: "z-billing".to_string(),
                disabled: false,
            }]
        );
        assert!(!client.disabled);
        assert!(registry.for_identity(Uuid::new_v4()).is_none());
    }

    #[test]
    fn invalid_registrations_stop_startup() {
        let other = "0b7e3a52-1d7f-4a8e-8c55-9d3a6e2f4b11";
        let cases = [
            ("not json", "not json".to_string()),
            ("object", entry("aura-gateway", GATEWAY, "z-billing")),
            (
                "bad id",
                format!("[{}]", entry("Aura_Gateway", GATEWAY, "z-billing")),
            ),
            ("empty id", format!("[{}]", entry("", GATEWAY, "z-billing"))),
            (
                "bad uuid",
                format!("[{}]", entry("aura-gateway", "nope", "z-billing")),
            ),
            (
                "nil uuid",
                format!(
                    "[{}]",
                    entry("aura-gateway", &Uuid::nil().to_string(), "z-billing")
                ),
            ),
            (
                "empty audience",
                format!("[{}]", entry("aura-gateway", GATEWAY, "")),
            ),
            (
                "spaced audience",
                format!("[{}]", entry("aura-gateway", GATEWAY, " z-billing")),
            ),
            (
                "jwt audience",
                format!("[{}]", entry("aura-gateway", GATEWAY, ZERO_VAULT)),
            ),
            (
                "duplicate id",
                format!(
                    "[{},{}]",
                    entry("aura-gateway", GATEWAY, "z-billing"),
                    entry("aura-gateway", other, "z-billing")
                ),
            ),
            (
                "duplicate identity",
                format!(
                    "[{},{}]",
                    entry("aura-gateway", GATEWAY, "z-billing"),
                    entry("other", GATEWAY, "z-other")
                ),
            ),
            (
                "unknown field",
                format!(
                    r#"[{{"client_id":"aura-gateway","identity_id":"{GATEWAY}","audience":"z-billing","secret":"x"}}]"#
                ),
            ),
            (
                "missing field",
                r#"[{"client_id":"aura-gateway","audience":"z-billing"}]"#.to_string(),
            ),
        ];
        for (name, raw) in cases {
            assert!(parse(&raw).is_err(), "{name} must be refused: {raw}");
        }
    }

    #[test]
    fn a_disabled_entry_stays_a_service_without_tokens() {
        let registry = parse(&format!(
            r#"[{{"client_id":"aura-gateway","identity_id":"{GATEWAY}","audience":"z-billing","disabled":true}}]"#
        ))
        .unwrap();
        let identity_id: Uuid = GATEWAY.parse().unwrap();
        assert!(registry.for_identity(identity_id).unwrap().disabled);
        assert!(registry.grants()[0].disabled);
    }

    #[test]
    fn two_services_may_share_an_audience() {
        let other = "0b7e3a52-1d7f-4a8e-8c55-9d3a6e2f4b11";
        let registry = parse(&format!(
            "[{},{}]",
            entry("aura-gateway", GATEWAY, "z-billing"),
            entry("aura-gateway-staging", other, "z-billing")
        ))
        .unwrap();
        assert_eq!(registry.grants().len(), 2);
    }
}
