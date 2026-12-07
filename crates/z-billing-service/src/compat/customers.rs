//! Stripe customer mappings keyed by the authenticated ZERO identity.
use axum::http::StatusCode;
use sha2::{Digest, Sha256};

use super::{pool, CompatError};
use crate::AppState;

pub(super) async fn lookup(state: &AppState, user: &str) -> Result<Option<String>, CompatError> {
    Ok(sqlx::query_scalar(
        "SELECT stripe_customer_id FROM compat_customers WHERE zero_user_id = $1 AND stripe_customer_id IS NOT NULL",
    )
    .bind(user)
    .fetch_optional(pool(state)?)
    .await?)
}

pub(super) async fn ensure(state: &AppState, user: &str) -> Result<String, CompatError> {
    ensure_at(state, user, "https://api.stripe.com").await
}

async fn ensure_at(state: &AppState, user: &str, origin: &str) -> Result<String, CompatError> {
    ensure_with_details(state, user, origin, &[]).await
}

/// Billing fields describe a newly created customer; they never select one.
pub(super) async fn ensure_with_details(
    state: &AppState,
    user: &str,
    origin: &str,
    details: &[(&str, &str)],
) -> Result<String, CompatError> {
    if let Some(id) = lookup(state, user).await? {
        return Ok(id);
    }
    let key = state
        .config
        .stripe_api_key
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CompatError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "STRIPE_UNAVAILABLE",
                "Stripe is not configured",
            )
        })?;
    let id = create(&reqwest::Client::new(), origin, key, user, details).await?;
    sqlx::query("INSERT INTO compat_customers(zero_user_id,stripe_customer_id) VALUES ($1,$2) ON CONFLICT (zero_user_id) DO UPDATE SET stripe_customer_id=EXCLUDED.stripe_customer_id WHERE compat_customers.stripe_customer_id IS NULL").bind(user).bind(&id).execute(pool(state)?).await?;
    // If a concurrent caller won, always use the durable winner's customer.
    lookup(state, user).await?.ok_or_else(|| {
        CompatError::new(
            StatusCode::CONFLICT,
            "CUSTOMER_UNAVAILABLE",
            "Customer mapping changed",
        )
    })
}

async fn create(
    client: &reqwest::Client,
    origin: &str,
    key: &str,
    user: &str,
    details: &[(&str, &str)],
) -> Result<String, CompatError> {
    #[derive(serde::Deserialize)]
    struct Customer {
        id: String,
    }
    fn unavailable(_: reqwest::Error) -> CompatError {
        CompatError::new(
            StatusCode::BAD_GATEWAY,
            "STRIPE_ERROR",
            "Customer creation failed",
        )
    }
    let idempotency = format!("zero-customer-{:x}", Sha256::digest(user.as_bytes()));
    let mut fields = details.to_vec();
    fields.push(("metadata[zeroUserId]", user));
    let customer: Customer = client
        .post(format!("{origin}/v1/customers"))
        .bearer_auth(key)
        .header("Stripe-Version", crate::compat::STRIPE_VERSION)
        .header("Idempotency-Key", idempotency)
        .form(&fields)
        .send()
        .await
        .map_err(unavailable)?
        .error_for_status()
        .map_err(unavailable)?
        .json()
        .await
        .map_err(unavailable)?;
    if customer.id.is_empty() {
        return Err(CompatError::new(
            StatusCode::BAD_GATEWAY,
            "STRIPE_ERROR",
            "Missing customer ID",
        ));
    }
    Ok(customer.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wiremock::{
        matchers::{header, method, path},
        Mock, MockServer, ResponseTemplate,
    };

    #[sqlx::test(migrations = "../z-billing-store/migrations")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn concurrent_requests_share_one_customer(pool: sqlx::PgPool) {
        let mock = MockServer::start().await;
        let owner = "owner@example";
        let key = format!("zero-customer-{:x}", Sha256::digest(owner.as_bytes()));
        Mock::given(method("POST"))
            .and(path("/v1/customers"))
            .and(header("idempotency-key", key.as_str()))
            .and(header("authorization", "Bearer fixture"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"id":"cus_one"})),
            )
            .mount(&mock)
            .await;
        let config = crate::ServiceConfig {
            stripe_api_key: Some("fixture".into()),
            ..Default::default()
        };
        let state = AppState::new(Arc::new(z_billing_store::PgStore::new(pool)), config);
        let uri = mock.uri();
        let (a, b) = tokio::join!(
            ensure_at(&state, owner, &uri),
            ensure_at(&state, owner, &uri)
        );
        assert_eq!(a.unwrap(), "cus_one");
        assert_eq!(b.unwrap(), "cus_one");
        assert_eq!(
            lookup(&state, owner).await.unwrap().as_deref(),
            Some("cus_one")
        );
        assert_eq!(lookup(&state, "other").await.unwrap(), None);
    }
}
