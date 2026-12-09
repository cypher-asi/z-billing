//! `GET /v1/auth/oauth/providers`: which OAuth providers this server can
//! sign in with, so clients offer only those.
//!
//! Unauthenticated on purpose: sign-in pages call it before anyone is
//! signed in. It returns provider names only, never client IDs, secrets or
//! redirect URIs.

use axum::{extract::State, response::Json};
use serde::Serialize;
use std::sync::Arc;
use zid_methods::OAuthProvider;

use crate::config::Config;
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct OAuthProvidersResponse {
    /// Configured providers as named in API paths (`google`, `x`, `epic`),
    /// in a fixed order.
    pub providers: Vec<&'static str>,
}

/// Providers whose client ID, secret and redirect URI are all set.
pub(crate) fn configured_oauth_providers(config: &Config) -> Vec<&'static str> {
    OAuthProvider::ALL
        .iter()
        .filter(|provider| {
            let configured = match provider {
                OAuthProvider::Google => &config.oauth_google,
                OAuthProvider::X => &config.oauth_x,
                OAuthProvider::EpicGames => &config.oauth_epic,
            };
            configured.is_some()
        })
        .map(OAuthProvider::api_name)
        .collect()
}

/// GET /v1/auth/oauth/providers
pub async fn list_oauth_providers(
    State(state): State<Arc<AppState>>,
) -> Json<OAuthProvidersResponse> {
    Json(OAuthProvidersResponse {
        providers: configured_oauth_providers(&state.config),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{OAuthProviderConfig, StorageConfig};
    use axum::{
        body::{to_bytes, Body},
        extract::ConnectInfo,
        http::{Request, StatusCode},
    };
    use std::net::SocketAddr;
    use tower::ServiceExt;

    const CLIENT_ID: &str = "client-id-must-not-leak";
    const SECRET: &str = "client-secret-must-not-leak";

    fn provider() -> Option<OAuthProviderConfig> {
        Some(OAuthProviderConfig {
            client_id: CLIENT_ID.into(),
            client_secret: SECRET.into(),
            redirect_uri: "https://zauth.zero.tech/oauth/callback".into(),
        })
    }

    fn config() -> Config {
        let address = SocketAddr::from(([127, 0, 0, 1], 0));
        crate::embedded_config(address, [7; 32], StorageConfig::Memory)
    }

    async fn get(config: Config, path: &str) -> (StatusCode, String) {
        let state = Arc::new(AppState::new(config).await.unwrap());
        let mut request = Request::get(path).body(Body::empty()).unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 1], 443))));
        let response = crate::create_router(state).oneshot(request).await.unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[test]
    fn lists_only_configured_providers_in_a_fixed_order() {
        let mut config = config();
        assert!(configured_oauth_providers(&config).is_empty());

        config.oauth_x = provider();
        assert_eq!(configured_oauth_providers(&config), ["x"]);

        config.oauth_epic = provider();
        config.oauth_google = provider();
        assert_eq!(configured_oauth_providers(&config), ["google", "x", "epic"]);
    }

    #[tokio::test]
    async fn endpoint_answers_without_a_session_and_with_names_only() {
        let (status, body) = get(config(), "/v1/auth/oauth/providers").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, r#"{"providers":[]}"#);

        let mut config = config();
        config.oauth_google = provider();
        let (status, body) = get(config, "/v1/auth/oauth/providers").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, r#"{"providers":["google"]}"#);
        assert!(
            !body.contains(CLIENT_ID) && !body.contains(SECRET),
            "{body}"
        );
    }

    #[tokio::test]
    async fn provider_routes_still_start_flows() {
        let (status, body) = get(config(), "/v1/auth/oauth/x").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("not configured"), "{body}");
    }
}
