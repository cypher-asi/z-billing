pub mod config;
pub mod deployment;
pub mod email;
pub mod oauth_clients;
pub mod service_clients;
pub mod state;
pub mod web_app;

mod api;
mod build_commit;
mod database_config;
#[cfg(feature = "rocksdb")]
mod embedded;
mod error;
pub mod events;
mod extractors;
mod http_layers;
mod ip_limits;
mod log_privacy;
mod middleware;
mod opaque_setup;
mod request_context;
mod service_keys;
mod stream_slots;
mod validation;
mod wallet_auth_config;

use axum::{
    extract::DefaultBodyLimit,
    routing::{delete, get, patch, post},
    Router,
};
use std::net::SocketAddr;
use std::sync::Arc;
use tower_http::trace::{DefaultMakeSpan, TraceLayer};

use config::Config;
use state::AppState;

#[cfg(feature = "rocksdb")]
pub use embedded::{serve_embedded, start_embedded};

pub fn create_router(state: Arc<AppState>) -> Router {
    Router::new()
        // Health checks
        .route("/health", get(api::health::health_check))
        .route("/ready", get(api::health::readiness_check))
        // Identity management (self-sovereign creation)
        .route(
            "/v1/identity",
            get(api::identity::get_current_identity).post(api::identity::create_identity),
        )
        .route(
            "/v1/identity/:identity_id",
            get(api::identity::get_identity),
        )
        // Identity creation (managed tier) — OPAQUE 2-step email registration
        .route(
            "/v1/identity/email/register/init",
            post(api::identity_creation::create_email_identity_init),
        )
        .route(
            "/v1/identity/email/register/finish",
            post(api::identity_creation::create_email_identity_finish),
        )
        .route(
            "/v1/identity/oauth/:provider",
            post(api::identity_creation::initiate_oauth_identity),
        )
        .route(
            "/v1/identity/oauth/:provider/callback",
            post(api::identity_creation::complete_oauth_identity),
        )
        .route(
            "/v1/identity/wallet/challenge",
            post(api::identity_creation::initiate_wallet_identity),
        )
        .route(
            "/v1/identity/wallet/verify",
            post(api::identity_creation::complete_wallet_identity),
        )
        // Identity tier and upgrade
        .route(
            "/v1/identity/tier",
            get(api::identity_creation::get_tier_status),
        )
        .route(
            "/v1/identity/upgrade",
            post(api::identity_creation::upgrade_identity),
        )
        // Ceremonies (self-sovereign only)
        .route("/v1/identity/freeze", post(api::identity::freeze_identity))
        .route(
            "/v1/identity/unfreeze",
            post(api::identity::unfreeze_identity),
        )
        .route(
            "/v1/identity/recovery",
            post(api::identity::recovery_ceremony),
        )
        .route(
            "/v1/identity/rotation",
            post(api::identity::rotation_ceremony),
        )
        // Machine key management
        .route("/v1/machines/enroll", post(api::machines::enroll_machine))
        .route("/v1/machines", get(api::machines::list_machines))
        .route(
            "/v1/machines/:machine_id",
            delete(api::machines::revoke_machine),
        )
        // Namespace management
        .route("/v1/namespaces", post(api::namespaces::create_namespace))
        .route("/v1/namespaces", get(api::namespaces::list_namespaces))
        .route(
            "/v1/namespaces/:namespace_id",
            get(api::namespaces::get_namespace),
        )
        .route(
            "/v1/namespaces/:namespace_id",
            patch(api::namespaces::update_namespace),
        )
        .route(
            "/v1/namespaces/:namespace_id/deactivate",
            post(api::namespaces::deactivate_namespace),
        )
        .route(
            "/v1/namespaces/:namespace_id/reactivate",
            post(api::namespaces::reactivate_namespace),
        )
        .route(
            "/v1/namespaces/:namespace_id",
            delete(api::namespaces::delete_namespace),
        )
        // Namespace members
        .route(
            "/v1/namespaces/:namespace_id/members",
            get(api::namespaces::list_members),
        )
        .route(
            "/v1/namespaces/:namespace_id/members",
            post(api::namespace_invites::invite_member),
        )
        .route(
            "/v1/namespace-invites",
            get(api::namespace_invites::list_invites),
        )
        .route(
            "/v1/namespaces/:namespace_id/invites/accept",
            post(api::namespace_invites::accept_invite),
        )
        .route(
            "/v1/namespaces/:namespace_id/invites/decline",
            post(api::namespace_invites::decline_invite),
        )
        .route(
            "/v1/namespaces/:namespace_id/members/:identity_id",
            patch(api::namespaces::update_member),
        )
        .route(
            "/v1/namespaces/:namespace_id/members/:identity_id",
            delete(api::namespaces::remove_member),
        )
        // Authentication
        .route("/v1/auth/challenge", get(api::auth::get_challenge))
        .route("/v1/auth/login/machine", post(api::auth::login_machine))
        .route(
            "/v1/auth/login/email/init",
            post(api::auth::login_email_init),
        )
        .route(
            "/v1/auth/login/email/finish",
            post(api::auth::login_email_finish),
        )
        .route(
            "/v1/auth/wallet/nonce",
            post(api::auth_wallet::wallet_sign_in_nonce),
        )
        .route(
            "/v1/auth/login/wallet",
            post(api::auth_wallet::login_wallet),
        )
        // Static, so it takes precedence over `oauth/:provider`.
        .route(
            "/v1/auth/oauth/providers",
            get(api::oauth_providers::list_oauth_providers),
        )
        .route("/v1/auth/oauth/:provider", get(api::auth::oauth_initiate))
        .route(
            "/v1/auth/oauth/:provider/callback",
            post(api::auth::oauth_complete),
        )
        // zauth as an authorization server for registered apps (zpay)
        .route(
            "/v1/oauth/authorize/check",
            get(api::oauth_server::authorize_check),
        )
        .route(
            "/v1/oauth/authorize",
            post(api::oauth_server::authorize_approve),
        )
        .route("/v1/oauth/token", post(api::oauth_server::token))
        // Email verification, password reset and change
        .route(
            "/v1/auth/email/verify",
            post(api::email_account::verify_email),
        )
        .route(
            "/v1/auth/email/verify/resend",
            post(api::email_account::resend_verification),
        )
        .route(
            "/v1/auth/email/status",
            get(api::email_account::email_status),
        )
        .route(
            "/v1/auth/password/reset/request",
            post(api::email_account::request_password_reset),
        )
        .route(
            "/v1/auth/password/reset/init",
            post(api::email_account::password_reset_init),
        )
        .route(
            "/v1/auth/password/reset/finish",
            post(api::email_account::password_reset_finish),
        )
        .route(
            "/v1/auth/password/change/init",
            post(api::email_account::change_password_init),
        )
        .route(
            "/v1/auth/password/change/finish",
            post(api::email_account::change_password_finish),
        )
        // Credentials
        .route("/v1/credentials", get(api::credentials::list_credentials))
        .route(
            "/v1/credentials/email/register/init",
            post(api::credentials::add_email_credential_init),
        )
        .route(
            "/v1/credentials/email/register/finish",
            post(api::credentials::add_email_credential_finish),
        )
        .route(
            "/v1/credentials/wallet/nonce",
            post(api::credentials::wallet_link_nonce),
        )
        .route(
            "/v1/credentials/wallet",
            post(api::credentials::add_wallet_credential),
        )
        // `oauth/:provider` routes take precedence over the generic
        // `:method_type/:method_id` ones, so they carry DELETE and PUT too.
        .route(
            "/v1/credentials/oauth/:provider",
            post(api::credentials::initiate_oauth_link)
                .delete(api::credentials::remove_oauth_credential),
        )
        .route(
            "/v1/credentials/oauth/:provider/primary",
            axum::routing::put(api::credentials::set_primary_oauth_credential),
        )
        .route(
            "/v1/credentials/oauth/:provider/callback",
            post(api::credentials::complete_oauth_link),
        )
        .route(
            "/v1/credentials/:method_type/:method_id",
            delete(api::credentials::revoke_credential),
        )
        .route(
            "/v1/credentials/:method_type/:method_id/primary",
            axum::routing::put(api::credentials::set_primary_credential),
        )
        // Sessions
        .route("/v1/auth/refresh", post(api::sessions::refresh_session))
        .route("/v1/session/revoke", post(api::sessions::revoke_session))
        .route(
            "/v1/session/revoke-all",
            post(api::sessions::revoke_all_sessions),
        )
        .route("/v1/auth/introspect", post(api::sessions::introspect_token))
        .route("/.well-known/jwks.json", get(api::sessions::jwks_endpoint))
        // Integrations (API key) and their administration
        .route("/v1/events/stream", get(api::event_stream::event_stream))
        .route(
            "/v1/integrations/events",
            get(api::integrations::poll_events),
        )
        .merge(admin_routes())
        // Profile and public avatar images
        .merge(api::profile::routes())
        // Scheduled maintenance (Vercel Cron, see vercel.json)
        .route("/cron/cleanup", get(api::cron::cleanup))
        .route("/cron/webhooks", get(api::cron::webhooks))
        .route(
            "/cron/rotate-signing-key",
            get(api::cron::rotate_signing_key),
        )
        // Shared-storage per-IP limits on anonymous endpoints that write
        // rows; a route layer, so it sees the matched route.
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::ip_limits::anonymous_endpoint_limit_middleware,
        ))
        // Middleware (order matters: last added = first executed)
        .layer(TraceLayer::new_for_http().make_span_with(DefaultMakeSpan::default()))
        .layer(DefaultBodyLimit::max(validation::MAX_REQUEST_BODY_BYTES))
        .layer(http_layers::build_cors_layer(
            &state.config.cors_allowed_origins,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::middleware::rate_limit_middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::middleware::request_id_middleware,
        ))
        // Outermost, so rate-limit and preflight answers get them too.
        .layer(axum::middleware::from_fn(http_layers::security_headers))
        .with_state(state)
}

/// `/v1/admin/*`: every handler takes `AdminUser`, so each route refuses
/// anyone not on `ADMIN_IDENTITY_IDS`.
fn admin_routes() -> Router<Arc<AppState>> {
    use api::admin;
    Router::new()
        .route(
            "/v1/admin/identities/:id/disable",
            post(admin::disable_identity),
        )
        .route(
            "/v1/admin/identities/:id/enable",
            post(admin::enable_identity),
        )
        .route(
            "/v1/admin/token-families/:id/revoke",
            post(admin::revoke_token_family),
        )
        .route(
            "/v1/admin/signing-keys/rotate",
            post(admin::rotate_signing_key),
        )
        .route("/v1/admin/integrations", post(admin::register_integration))
        .route(
            "/v1/admin/integrations/:id/keys",
            post(admin::rotate_integration_key),
        )
        .route(
            "/v1/admin/integrations/:id/revoke",
            post(admin::revoke_integration),
        )
        .route(
            "/v1/admin/integrations/:id/webhook",
            axum::routing::put(admin::update_integration_webhook),
        )
}

/// Name of the environment variable that switches cleanup to the cron endpoint.
pub use api::cron::CRON_SECRET_ENV;

/// Interval of the in-process cleanup and key-rotation jobs.
const MAINTENANCE_INTERVAL_SECS: u64 = 300;
/// Interval of the in-process webhook drain (the cron runs it every minute).
const WEBHOOK_DRAIN_INTERVAL_SECS: u64 = 60;

/// Start the in-process loops that run the cron jobs: the webhook drain
/// every minute, cleanup of every family and the scheduled signing-key
/// rotation every five minutes.
///
/// Long-lived processes (self-hosted server, desktop app) call this once.
/// Serverless deployments skip it and rely on the `/cron/*` routes instead.
pub fn spawn_cleanup_task(state: &Arc<AppState>) {
    let maintenance = Arc::clone(state);
    // Detached on purpose: the loops live as long as the runtime.
    drop(tokio::spawn(async move {
        let mut interval =
            tokio::time::interval(std::time::Duration::from_secs(MAINTENANCE_INTERVAL_SECS));
        interval.tick().await;
        loop {
            interval.tick().await;
            run_maintenance_once(&maintenance).await;
        }
    }));
    let drains = Arc::clone(state);
    drop(tokio::spawn(async move {
        let mut interval =
            tokio::time::interval(std::time::Duration::from_secs(WEBHOOK_DRAIN_INTERVAL_SECS));
        loop {
            interval.tick().await;
            let settings = api::cron::maintenance::MaintenanceSettings::from_env();
            if let Err(error) = api::cron::maintenance::run_webhook_drain(&drains, &settings).await
            {
                tracing::warn!(?error, "Background webhook drain failed");
            }
        }
    }));
    tracing::info!(
        interval_secs = MAINTENANCE_INTERVAL_SECS,
        webhook_interval_secs = WEBHOOK_DRAIN_INTERVAL_SECS,
        "Started background maintenance tasks"
    );
}

/// One pass of the maintenance jobs; failures are logged, the loop goes on.
async fn run_maintenance_once(state: &AppState) {
    let settings = api::cron::maintenance::MaintenanceSettings::from_env();
    if let Err(error) = api::cron::maintenance::run_cleanup(state, &settings).await {
        tracing::warn!(?error, "Background cleanup failed");
    }
    if let Err(error) = api::cron::maintenance::run_rotation(state, &settings).await {
        tracing::warn!(?error, "Background signing key rotation failed");
    }
}

/// Settings of an embedded server (also a base for tests).
pub fn embedded_config(
    bind_address: SocketAddr,
    service_master_key: [u8; 32],
    storage: config::StorageConfig,
) -> Config {
    Config {
        bind_address,
        storage,
        service_master_key,
        jwt_issuer: "https://zid.zero.tech".to_string(),
        jwt_audience: "zero-vault".to_string(),
        access_token_expiry: 900,
        refresh_token_expiry: 2_592_000,
        oauth_google: None,
        oauth_x: None,
        oauth_epic: None,
        cors_allowed_origins: vec![],
        trusted_proxies: vec![],
        deployment: deployment::DeploymentConfig::self_hosted(),
        wallet_auth: zid_methods::WalletAuthConfig::default(),
        email: email::EmailConfig::log(),
        oauth_clients: oauth_clients::OAuthClients::zero_tech_defaults(),
        service_clients: service_clients::ServiceClients::default(),
    }
}

/// A server whose state is built (storage open and migrated, keys loaded),
/// not yet answering requests.
///
/// Splitting [`start`] from [`ReadyServer::run`] lets a caller that runs the
/// server in a background task still see a startup error: connections that
/// reach the listener of a server that failed to start are only reset.
pub struct ReadyServer {
    listener: tokio::net::TcpListener,
    app: Router,
}

impl ReadyServer {
    /// Serve requests until the listener fails.
    pub async fn run(self) -> anyhow::Result<()> {
        let bind_address = self.listener.local_addr()?;
        tracing::info!("Identity server listening on {}", bind_address);
        axum::serve(
            self.listener,
            self.app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await?;
        Ok(())
    }
}

/// Build the state for `config`; the returned server serves on `listener`.
pub async fn start(
    listener: tokio::net::TcpListener,
    config: Config,
) -> anyhow::Result<ReadyServer> {
    let state = Arc::new(AppState::new(config).await?);
    spawn_cleanup_task(&state);
    Ok(ReadyServer {
        listener,
        app: create_router(state),
    })
}

/// Build the state for `config` and serve it on `listener` until it fails.
pub async fn serve(listener: tokio::net::TcpListener, config: Config) -> anyhow::Result<()> {
    start(listener, config).await?.run().await
}
