//! Wallet sign-in settings from the environment.
//!
//! - `WALLET_AUTH_DOMAIN`: domain wallets sign in to (host, optionally
//!   `:port`); messages naming another domain are refused. Default
//!   `zauth.zero.tech`.
//! - `WALLET_AUTH_URI`: URI put in issued messages; its host must be the
//!   domain. Default `https://<domain>`.
//! - `WALLET_AUTH_CHAIN_IDS`: comma-separated EVM chain IDs accepted; the
//!   first is the default for nonce requests without one. Default `1`.
//! - `WALLET_AUTH_NONCE_TTL_SECS`: nonce lifetime, 1 to 3600. Default 300.

use anyhow::{bail, Context, Result};
use zid_methods::wallet_auth::{WalletAuthConfig, MAX_WALLET_NONCE_TTL_SECS};

/// Read the `WALLET_AUTH_*` variables.
pub fn wallet_auth_config_from_env() -> Result<WalletAuthConfig> {
    wallet_auth_config_from_lookup(|name| std::env::var(name).ok())
}

fn wallet_auth_config_from_lookup(
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<WalletAuthConfig> {
    let defaults = WalletAuthConfig::default();
    let read = |name: &str| {
        lookup(name)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let domain = read("WALLET_AUTH_DOMAIN").unwrap_or(defaults.domain);
    if domain.contains('/') || domain.contains(char::is_whitespace) {
        bail!("Invalid WALLET_AUTH_DOMAIN: {domain} (expected a host, e.g. zauth.zero.tech)");
    }
    let uri = read("WALLET_AUTH_URI").unwrap_or_else(|| format!("https://{domain}"));
    let evm_chain_ids = match read("WALLET_AUTH_CHAIN_IDS") {
        Some(raw) => parse_chain_ids(&raw)?,
        None => defaults.evm_chain_ids,
    };
    let nonce_ttl_secs = match read("WALLET_AUTH_NONCE_TTL_SECS") {
        Some(raw) => parse_ttl(&raw)?,
        None => defaults.nonce_ttl_secs,
    };
    let config = WalletAuthConfig {
        domain,
        uri,
        evm_chain_ids,
        nonce_ttl_secs,
    };
    config.validate().context("Invalid WALLET_AUTH_URI")?;
    Ok(config)
}

fn parse_chain_ids(raw: &str) -> Result<Vec<u64>> {
    let ids = raw
        .split(',')
        .map(|id| {
            id.trim()
                .parse::<u64>()
                .with_context(|| format!("Invalid WALLET_AUTH_CHAIN_IDS entry: {id}"))
        })
        .collect::<Result<Vec<_>>>()?;
    if ids.is_empty() {
        bail!("WALLET_AUTH_CHAIN_IDS must name at least one chain");
    }
    Ok(ids)
}

fn parse_ttl(raw: &str) -> Result<u64> {
    let ttl: u64 = raw
        .parse()
        .with_context(|| format!("Invalid WALLET_AUTH_NONCE_TTL_SECS: {raw}"))?;
    if ttl == 0 || ttl > MAX_WALLET_NONCE_TTL_SECS {
        bail!("WALLET_AUTH_NONCE_TTL_SECS must be 1..={MAX_WALLET_NONCE_TTL_SECS}, got {ttl}");
    }
    Ok(ttl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn load(vars: &[(&str, &str)]) -> Result<WalletAuthConfig> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        wallet_auth_config_from_lookup(|name| vars.get(name).cloned())
    }

    #[test]
    fn defaults_to_zauth_mainnet() {
        let config = load(&[]).unwrap();
        assert_eq!(config, WalletAuthConfig::default());
        assert_eq!(config.domain, "zauth.zero.tech");
        assert_eq!(config.uri, "https://zauth.zero.tech");
        assert_eq!(config.evm_chain_ids, vec![1]);
        assert_eq!(config.nonce_ttl_secs, 300);
    }

    #[test]
    fn reads_overrides() {
        let config = load(&[
            ("WALLET_AUTH_DOMAIN", "localhost:3000"),
            ("WALLET_AUTH_URI", "http://localhost:3000"),
            ("WALLET_AUTH_CHAIN_IDS", "8453, 1"),
            ("WALLET_AUTH_NONCE_TTL_SECS", "120"),
        ])
        .unwrap();
        assert_eq!(config.domain, "localhost:3000");
        assert_eq!(config.uri, "http://localhost:3000");
        assert_eq!(config.evm_chain_ids, vec![8453, 1]);
        assert_eq!(config.nonce_ttl_secs, 120);
    }

    #[test]
    fn uri_follows_domain() {
        let config = load(&[("WALLET_AUTH_DOMAIN", "auth.example.com")]).unwrap();
        assert_eq!(config.uri, "https://auth.example.com");
    }

    #[test]
    fn rejects_invalid_values() {
        for vars in [
            [("WALLET_AUTH_DOMAIN", "https://zauth.zero.tech")],
            [("WALLET_AUTH_CHAIN_IDS", "1,mainnet")],
            [("WALLET_AUTH_NONCE_TTL_SECS", "0")],
            [("WALLET_AUTH_NONCE_TTL_SECS", "86400")],
            [("WALLET_AUTH_URI", "https://evil.example")],
        ] {
            assert!(load(&vars).is_err(), "{vars:?} should be rejected");
        }
    }
}
