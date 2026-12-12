//! Settings for aura-gateway's own zauth sign-in, used to call z-billing.

use std::sync::Arc;

use aura_router_proxy::zauth::{BillingAuth, ZauthConfig, ZidMachineSigner};
use uuid::Uuid;

/// Read the zauth settings with `var` (the environment in `main`) and build
/// the z-billing token source. The machine key is checked here, so a bad
/// key stops startup; zauth itself is first called on the first billing
/// request.
///
/// Required: `ZAUTH_URL`, `ZAUTH_IDENTITY_ID`, `ZAUTH_MACHINE_ID`,
/// `ZAUTH_MACHINE_KEY` (secret). Optional: `ZAUTH_MACHINE_KEY_EPOCH`
/// (default 0), `ZAUTH_AUDIENCE` (default `z-billing`),
/// `ZAUTH_CHALLENGE_PATH`, `ZAUTH_LOGIN_PATH`, `ZAUTH_REFRESH_PATH`.
pub fn billing_auth_from(
    var: impl Fn(&str) -> Option<String>,
    http: reqwest::Client,
) -> Result<BillingAuth, String> {
    let var = |name: &str| {
        var(name)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let required = |name: &str| var(name).ok_or_else(|| format!("{name} must be set"));
    let uuid = |name: &str| {
        required(name).and_then(|v| {
            Uuid::parse_str(&v).map_err(|_| format!("{name} must be a UUID, got '{v}'"))
        })
    };

    let base_url = required("ZAUTH_URL")?;
    if !(base_url.starts_with("https://") || base_url.starts_with("http://")) {
        return Err(format!(
            "ZAUTH_URL must be an http(s) URL, got '{base_url}'"
        ));
    }
    let identity_id = uuid("ZAUTH_IDENTITY_ID")?;
    let machine_id = uuid("ZAUTH_MACHINE_ID")?;
    let epoch = match var("ZAUTH_MACHINE_KEY_EPOCH") {
        None => 0,
        Some(v) => v
            .parse::<u64>()
            .map_err(|_| format!("ZAUTH_MACHINE_KEY_EPOCH must be a number, got '{v}'"))?,
    };
    // The key is a secret: never echoed in an error.
    let key = required("ZAUTH_MACHINE_KEY")?;
    let signer = ZidMachineSigner::from_hex_seed(&key, identity_id, machine_id, epoch)
        .map_err(|e| e.to_string())?;

    let mut config = ZauthConfig::new(base_url, machine_id);
    if let Some(audience) = var("ZAUTH_AUDIENCE") {
        config.audience = audience;
    }
    if let Some(path) = var("ZAUTH_CHALLENGE_PATH") {
        config.challenge_path = path;
    }
    if let Some(path) = var("ZAUTH_LOGIN_PATH") {
        config.login_path = path;
    }
    if let Some(path) = var("ZAUTH_REFRESH_PATH") {
        config.refresh_path = path;
    }

    Ok(BillingAuth::zauth(http, config, Arc::new(signer)))
}

#[cfg(test)]
mod tests {
    use super::billing_auth_from;
    use std::collections::HashMap;

    const SEED: &str = "0707070707070707070707070707070707070707070707070707070707070707";

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    fn complete() -> Vec<(&'static str, &'static str)> {
        vec![
            ("ZAUTH_URL", "https://zauth.zero.tech"),
            ("ZAUTH_IDENTITY_ID", "6e1f6a3c-6f5e-4c43-9a59-6d7d9f1f2a10"),
            ("ZAUTH_MACHINE_ID", "0b6c2a7e-3f4d-4b8a-9c1e-2d3f4a5b6c7d"),
            ("ZAUTH_MACHINE_KEY", SEED),
        ]
    }

    #[test]
    fn complete_settings_build_the_token_source() {
        let auth =
            billing_auth_from(env(&complete()), reqwest::Client::new()).expect("complete settings");
        let shown = format!("{auth:?}");
        assert!(shown.contains("z-billing"), "{shown}");
        assert!(!shown.contains(SEED), "the key must never be shown");
    }

    #[test]
    fn each_required_setting_is_named_when_missing() {
        for missing in [
            "ZAUTH_URL",
            "ZAUTH_IDENTITY_ID",
            "ZAUTH_MACHINE_ID",
            "ZAUTH_MACHINE_KEY",
        ] {
            let pairs: Vec<_> = complete()
                .into_iter()
                .filter(|(k, _)| *k != missing)
                .collect();
            let error = billing_auth_from(env(&pairs), reqwest::Client::new()).unwrap_err();
            assert_eq!(error, format!("{missing} must be set"));
        }
    }

    #[test]
    fn a_bad_key_stops_startup_without_echoing_it() {
        let mut pairs = complete();
        pairs.retain(|(k, _)| *k != "ZAUTH_MACHINE_KEY");
        pairs.push(("ZAUTH_MACHINE_KEY", "not-hex-secret-value"));
        let error = billing_auth_from(env(&pairs), reqwest::Client::new()).unwrap_err();
        assert!(error.contains("ZAUTH_MACHINE_KEY"), "{error}");
        assert!(!error.contains("not-hex-secret-value"), "{error}");
    }
}
