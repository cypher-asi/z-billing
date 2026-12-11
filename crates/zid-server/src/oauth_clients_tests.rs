use super::*;

const EXACT: &str = "https://zpay.zero.tech/operator/api/sign-in/callback";

fn zpay() -> OAuthClient {
    OAuthClients::zero_tech_defaults()
        .get(ZPAY_OPERATOR_CLIENT_ID)
        .cloned()
        .expect("zpay-operator is registered by default")
}

fn client(redirect_uri: &str) -> OAuthClient {
    OAuthClient {
        client_id: "app".to_string(),
        name: "App".to_string(),
        redirect_uris: vec![redirect_uri.to_string()],
        audience: "app-audience".to_string(),
    }
}

#[test]
fn the_default_registry_is_zpay_operator_for_z_billing() {
    let registry = OAuthClients::from_value(None, "zero-vault").unwrap();
    assert_eq!(registry, OAuthClients::zero_tech_defaults());
    let zpay = registry.get("zpay-operator").unwrap();
    assert_eq!(zpay.redirect_uris, vec![EXACT.to_string()]);
    assert_eq!(zpay.audience, "z-billing");
    assert_eq!(registry.audiences(), vec!["z-billing".to_string()]);
}

#[test]
fn the_exact_redirect_uri_is_accepted() {
    assert!(zpay().allows_redirect_uri(EXACT));
}

#[test]
fn near_miss_redirect_uris_are_refused() {
    let near_misses = [
        "https://zpay.zero.tech/operator",
        "https://zpay.zero.tech/operator/",
        "https://zpay.zero.tech/operator/api/sign-in/callback/",
        "https://zpay.zero.tech/operator/api/sign-in/callbacks",
        "https://zpay.zero.tech/operator/api/sign-in/callback?",
        "https://zpay.zero.tech/operator/api/sign-in/callback?next=https://evil.com",
        "https://zpay.zero.tech/operator/api/sign-in/callback#x",
        "https://zpay.zero.tech/operator/api/sign-in/callback/../../evil",
        "https://zpay.zero.tech/operator/api/sign-in/%63allback",
        "https://zpay.zero.tech/Operator/api/sign-in/callback",
        "http://zpay.zero.tech/operator/api/sign-in/callback",
        "HTTPS://zpay.zero.tech/operator/api/sign-in/callback",
        "https://ZPAY.zero.tech/operator/api/sign-in/callback",
        "https://zpay.zero.tech:443/operator/api/sign-in/callback",
        "https://zpay.zero.tech./operator/api/sign-in/callback",
        "https://zpay.zero.tech.evil.com/operator/api/sign-in/callback",
        "https://zpay.zero.tech@evil.com/operator/api/sign-in/callback",
        "https://evil.com/zpay.zero.tech/operator/api/sign-in/callback",
        "https://callback.evil.com/operator/api/sign-in/callback",
        "https://zauth.zero.tech/operator/api/sign-in/callback",
        "//zpay.zero.tech/operator/api/sign-in/callback",
        "/operator/api/sign-in/callback",
        " https://zpay.zero.tech/operator/api/sign-in/callback",
        "https://zpay.zero.tech/operator/api/sign-in/callback ",
        "https://zpay.zero.tech/operator/api/sign-in/callback\n",
        "",
    ];
    let zpay = zpay();
    for uri in near_misses {
        assert!(!zpay.allows_redirect_uri(uri), "accepted {uri:?}");
    }
}

#[test]
fn another_clients_uri_is_not_accepted() {
    let registry = OAuthClients::new(
        vec![zpay(), client("https://app.zero.tech/callback")],
        "zero-vault",
    )
    .unwrap();
    let zpay = registry.get("zpay-operator").unwrap();
    assert!(!zpay.allows_redirect_uri("https://app.zero.tech/callback"));
    assert!(registry.get("unknown").is_none());
    assert!(registry.get("ZPAY-OPERATOR").is_none());
    assert!(registry.get("zpay-operator ").is_none());
}

#[test]
fn none_and_an_empty_list_register_nothing() {
    for raw in ["none", "[]", " none "] {
        let registry = OAuthClients::from_value(Some(raw), "zero-vault").unwrap();
        assert!(registry.get("zpay-operator").is_none(), "{raw}");
        assert!(registry.audiences().is_empty());
    }
}

#[test]
fn a_json_registry_is_read() {
    let raw = r#"[{"client_id":"app","name":"App","redirect_uris":["https://app.zero.tech/cb","http://127.0.0.1:8080/cb"],"audience":"app"}]"#;
    let registry = OAuthClients::from_value(Some(raw), "zero-vault").unwrap();
    assert!(registry
        .get("app")
        .unwrap()
        .allows_redirect_uri("http://127.0.0.1:8080/cb"));
}

#[test]
fn invalid_registrations_stop_startup() {
    let bad_uris = [
        "https://*.zero.tech/callback",
        "https://app.zero.tech/*",
        "http://app.zero.tech/callback",
        "ftp://app.zero.tech/callback",
        "app.zero.tech/callback",
        "https://user@app.zero.tech/callback",
        "https://app.zero.tech/callback#frag",
        "https://App.zero.tech/callback",
        "https:///callback",
        "https://app.zero.tech/a/../callback",
        "https://app.zero.tech/a/%2E%2E/callback",
        "https://app.zero.tech/call back",
        "https://app.zero.tech\\@evil.com/",
    ];
    for uri in bad_uris {
        assert!(
            OAuthClients::new(vec![client(uri)], "zero-vault").is_err(),
            "registered {uri:?}"
        );
    }

    let mut same_audience = client("https://app.zero.tech/cb");
    same_audience.audience = "zero-vault".to_string();
    let error = OAuthClients::new(vec![same_audience], "zero-vault").unwrap_err();
    assert!(error.to_string().contains("JWT_AUDIENCE"), "{error}");

    let twice = vec![
        client("https://a.zero.tech/cb"),
        client("https://b.zero.tech/cb"),
    ];
    assert!(OAuthClients::new(twice, "zero-vault").is_err());

    let mut no_uris = client("https://app.zero.tech/cb");
    no_uris.redirect_uris.clear();
    assert!(OAuthClients::new(vec![no_uris], "zero-vault").is_err());

    let mut bad_id = client("https://app.zero.tech/cb");
    bad_id.client_id = "App Client".to_string();
    assert!(OAuthClients::new(vec![bad_id], "zero-vault").is_err());

    assert!(OAuthClients::from_value(Some("{not json"), "zero-vault").is_err());
    let with_secret = r#"[{"client_id":"a","name":"A","redirect_uris":["https://a.zero.tech/cb"],"audience":"a","secret":"x"}]"#;
    assert!(OAuthClients::from_value(Some(with_secret), "zero-vault").is_err());
}

#[test]
fn the_default_registry_refuses_a_z_billing_server_audience() {
    let error = OAuthClients::from_value(None, "z-billing").unwrap_err();
    assert!(format!("{error:#}").contains("OAUTH_CLIENTS"), "{error:#}");
}
