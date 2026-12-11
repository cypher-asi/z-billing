//! The apps that may sign users in through zauth's `/oauth/authorize`
//! (`OAUTH_CLIENTS`), and the exact-match redirect allowlist.
//!
//! Invariants:
//! - A redirect URI is allowed only when it equals a registered one byte for
//!   byte: no prefix matching, wildcards, normalization or case folding. So
//!   zauth can never be used as an open redirector.
//! - Registered URIs are absolute `https` URLs (plain `http` only for a
//!   loopback host) with a lowercase host and no userinfo, fragment,
//!   wildcard, backslash, whitespace or dot segments. Anything else stops
//!   startup, as do duplicate client ids, unknown fields and a client
//!   audience equal to `JWT_AUDIENCE` (a client token must never double as a
//!   full zauth token).
//! - Unset, the registry holds zpay's operator console only; `none` holds
//!   nothing and turns the authorization server off.

use anyhow::{bail, Context, Result};
use serde::Deserialize;

/// Environment variable holding the registry (JSON array, or `none`).
pub const OAUTH_CLIENTS_ENV: &str = "OAUTH_CLIENTS";

/// Client id of zpay's operator console.
pub const ZPAY_OPERATOR_CLIENT_ID: &str = "zpay-operator";

/// One registered app: a public client that must use PKCE S256.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OAuthClient {
    /// `[a-z0-9-]`, sent as `client_id`.
    pub client_id: String,
    /// Shown on the authorize page ("Continue to …").
    pub name: String,
    /// The only addresses a code or error is ever sent to, matched exactly.
    pub redirect_uris: Vec<String>,
    /// The `aud` of the tokens issued to this client (e.g. `z-billing`).
    pub audience: String,
}

impl OAuthClient {
    /// Whether `uri` is exactly one of this client's redirect URIs.
    pub fn allows_redirect_uri(&self, uri: &str) -> bool {
        self.redirect_uris.iter().any(|allowed| allowed == uri)
    }
}

/// The registry of [`OAuthClient`]s.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OAuthClients {
    clients: Vec<OAuthClient>,
}

impl OAuthClients {
    /// The built-in registry: zpay's operator console.
    pub fn zero_tech_defaults() -> Self {
        Self {
            clients: vec![OAuthClient {
                client_id: ZPAY_OPERATOR_CLIENT_ID.to_string(),
                name: "zpay operator console".to_string(),
                redirect_uris: vec![
                    "https://zpay.zero.tech/operator/api/sign-in/callback".to_string()
                ],
                audience: "z-billing".to_string(),
            }],
        }
    }

    /// A checked registry; `jwt_audience` is the server's own audience.
    pub fn new(clients: Vec<OAuthClient>, jwt_audience: &str) -> Result<Self> {
        let registry = Self { clients };
        registry.validate(jwt_audience)?;
        Ok(registry)
    }

    /// The registry from [`OAUTH_CLIENTS_ENV`].
    pub fn from_env(jwt_audience: &str) -> Result<Self> {
        let raw = std::env::var(OAUTH_CLIENTS_ENV).ok();
        Self::from_value(raw.as_deref(), jwt_audience)
    }

    /// The registry from the variable's value: unset is the default, `none`
    /// is empty, anything else a JSON array of clients.
    pub fn from_value(raw: Option<&str>, jwt_audience: &str) -> Result<Self> {
        let clients = match raw.map(str::trim) {
            None => Self::zero_tech_defaults().clients,
            Some("none") => Vec::new(),
            Some(json) => serde_json::from_str(json)
                .with_context(|| format!("{OAUTH_CLIENTS_ENV} is not a JSON array of clients"))?,
        };
        Self::new(clients, jwt_audience)
    }

    /// The client with exactly this id.
    pub fn get(&self, client_id: &str) -> Option<&OAuthClient> {
        self.clients.iter().find(|c| c.client_id == client_id)
    }

    /// Every client audience, once each.
    pub fn audiences(&self) -> Vec<String> {
        let mut audiences: Vec<String> = Vec::new();
        for client in &self.clients {
            if !audiences.contains(&client.audience) {
                audiences.push(client.audience.clone());
            }
        }
        audiences
    }

    fn validate(&self, jwt_audience: &str) -> Result<()> {
        for (index, client) in self.clients.iter().enumerate() {
            let id = &client.client_id;
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                bail!("{OAUTH_CLIENTS_ENV}: client_id {id:?} must be [a-z0-9-]");
            }
            if self.clients[..index].iter().any(|c| &c.client_id == id) {
                bail!("{OAUTH_CLIENTS_ENV}: client_id {id} is registered twice");
            }
            if client.name.trim().is_empty() || client.audience.trim().is_empty() {
                bail!("{OAUTH_CLIENTS_ENV}: client {id} needs a name and an audience");
            }
            if client.audience == jwt_audience {
                bail!(
                    "{OAUTH_CLIENTS_ENV}: client {id} has audience {:?}, the same as \
                     JWT_AUDIENCE; its tokens would be full zauth tokens. Change \
                     JWT_AUDIENCE or set {OAUTH_CLIENTS_ENV}",
                    client.audience
                );
            }
            if client.redirect_uris.is_empty() {
                bail!("{OAUTH_CLIENTS_ENV}: client {id} has no redirect_uris");
            }
            for uri in &client.redirect_uris {
                check_redirect_uri(uri)
                    .with_context(|| format!("{OAUTH_CLIENTS_ENV}: client {id}: {uri:?}"))?;
            }
        }
        Ok(())
    }
}

/// Whether `uri` may be registered as a redirect URI.
fn check_redirect_uri(uri: &str) -> Result<()> {
    if uri
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '*' | '#' | '\\'))
    {
        bail!("no whitespace, wildcards, fragments or backslashes");
    }
    let (scheme, rest) = uri.split_once("://").context("must be an absolute URL")?;
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = authority
        .rsplit_once(':')
        .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(authority, |(host, _)| host);
    if authority.contains('@') {
        bail!("no userinfo");
    }
    if host.is_empty() || host != host.to_ascii_lowercase() {
        bail!("needs a lowercase host");
    }
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    match scheme {
        "https" => {}
        "http" if loopback => {}
        _ => bail!("must be https (http only for a loopback host)"),
    }
    let lower = path.to_ascii_lowercase();
    let dot_segment = lower
        .split(['/', '?'])
        .any(|segment| matches!(segment, "." | ".." | "%2e" | "%2e%2e" | ".%2e" | "%2e."));
    if dot_segment {
        bail!("no dot segments");
    }
    Ok(())
}

#[cfg(test)]
#[path = "oauth_clients_tests.rs"]
mod tests;
