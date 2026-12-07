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

/// Map `user` to Stripe customer `id` unless it already has a customer.
///
/// Racing requests for one user get the same customer from Stripe's
/// idempotency key, so their inserts collide on `stripe_customer_id` as well as
/// on `zero_user_id`. `ON CONFLICT (zero_user_id)` would only absorb the second
/// and fail the losing request on the first, so the insert names no conflict
/// target and the attach to an existing customer-less row is a separate update.
async fn save(db: &sqlx::PgPool, user: &str, id: &str) -> Result<(), CompatError> {
    let inserted = sqlx::query(
        "INSERT INTO compat_customers(zero_user_id,stripe_customer_id) VALUES ($1,$2) ON CONFLICT DO NOTHING",
    )
    .bind(user)
    .bind(id)
    .execute(db)
    .await?
    .rows_affected();
    if inserted == 0 {
        // A WILD-only owner has a row without a Stripe customer.
        sqlx::query(
            "UPDATE compat_customers SET stripe_customer_id=$2 WHERE zero_user_id=$1 AND stripe_customer_id IS NULL",
        )
        .bind(user)
        .bind(id)
        .execute(db)
        .await?;
    }
    Ok(())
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

    /// Stripe replays one customer per idempotency key, as the real API does.
    struct IdempotentCustomers;

    impl wiremock::Respond for IdempotentCustomers {
        fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
            let key = request
                .headers
                .get("idempotency-key")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            let id = format!("cus_{}", key.trim_start_matches("zero-customer-"));
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "id": id }))
        }
    }

    /// Many owners, each requested several times at once, so the inserts of
    /// one owner's racing requests overlap inside PostgreSQL. Every fourth
    /// owner starts as a WILD-only row without a Stripe customer.
    #[sqlx::test(migrations = "../z-billing-store/migrations")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn racing_requests_for_many_owners_all_succeed(pool: sqlx::PgPool) {
        const OWNERS: usize = 200;
        const REQUESTS_PER_OWNER: usize = 4;
        let owners: Vec<String> = (0..OWNERS).map(|n| format!("owner-{n}@example")).collect();
        for owner in owners.iter().step_by(4) {
            sqlx::query("INSERT INTO compat_customers(zero_user_id) VALUES ($1)")
                .bind(owner)
                .execute(&pool)
                .await
                .unwrap();
        }
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/customers"))
            .respond_with(IdempotentCustomers)
            .mount(&mock)
            .await;
        let config = crate::ServiceConfig {
            stripe_api_key: Some("fixture".into()),
            ..Default::default()
        };
        let state = AppState::new(Arc::new(z_billing_store::PgStore::new(pool)), config);
        let uri = mock.uri();
        let (state, uri) = (&state, uri.as_str());
        let requests = owners
            .iter()
            .flat_map(|owner| std::iter::repeat(owner).take(REQUESTS_PER_OWNER))
            .map(|owner| async move { (owner, ensure_at(state, owner, uri).await) });
        for (owner, result) in futures::future::join_all(requests).await {
            let expected = format!("cus_{:x}", Sha256::digest(owner.as_bytes()));
            match result {
                Ok(id) => assert_eq!(id, expected, "{owner}"),
                Err(error) => panic!("{owner}: {error:?}"),
            }
        }
        let mapped: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM compat_customers WHERE stripe_customer_id IS NOT NULL",
        )
        .fetch_one(state.store.payments_pool().unwrap())
        .await
        .unwrap();
        assert_eq!(mapped, OWNERS as i64);
    }
}
