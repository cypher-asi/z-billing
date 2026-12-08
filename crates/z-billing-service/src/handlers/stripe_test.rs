//! Optional separate Stripe test account for the operator console.
//!
//! Mounted only when `STRIPE_TEST_API_KEY` (and, for the webhook,
//! `STRIPE_TEST_WEBHOOK_SECRET`) are set. Test-mode records go to
//! `stripe_test_events` / `stripe_test_customers`, tagged `livemode = false`;
//! nothing here reads or writes live billing tables. See
//! docs/operator-stripe-modes.md.
use std::sync::Arc;

use axum::{
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use chrono::{DateTime, TimeZone, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::AppState;

/// Signed webhook endpoint of the test account. Separate from `/webhooks/stripe`.
pub(crate) const WEBHOOK_PATH: &str = "/webhooks/stripe/test";
/// Response header naming the Stripe mode a console response belongs to.
pub(crate) const MODE_HEADER: &str = "x-zpay-stripe-mode";

pub(crate) fn routes(state: &Arc<AppState>) -> Router<Arc<AppState>> {
    let Some(_) = state.stripe_test.as_ref().filter(|c| c.has_webhook_secret()) else {
        return Router::new();
    };
    Router::new().route(WEBHOOK_PATH, post(webhook))
}

fn reply(status: StatusCode, message: &'static str) -> Response {
    let mut res = (status, message).into_response();
    res.headers_mut().insert(MODE_HEADER, HeaderValue::from_static("test"));
    res
}

async fn webhook(State(state): State<Arc<AppState>>, headers: HeaderMap, body: String) -> Response {
    let Some(stripe) = state.stripe_test.as_ref() else {
        return reply(StatusCode::NOT_FOUND, "Stripe test mode is not configured");
    };
    let Some(signature) = headers.get("stripe-signature").and_then(|v| v.to_str().ok()) else {
        return reply(StatusCode::BAD_REQUEST, "Missing signature");
    };
    if stripe.verify_webhook_signature(&body, signature).is_err() {
        tracing::warn!("Invalid signature on the Stripe test-mode webhook");
        return reply(StatusCode::BAD_REQUEST, "Invalid webhook signature");
    }
    let Ok(event) = serde_json::from_str::<Value>(&body) else {
        return reply(StatusCode::BAD_REQUEST, "Invalid event");
    };
    // Only events Stripe marks as test mode. A missing flag is refused too.
    if event.get("livemode") != Some(&Value::Bool(false)) {
        tracing::error!("Stripe test-mode webhook refused an event that is not livemode=false");
        return reply(StatusCode::BAD_REQUEST, "Only test-mode (livemode=false) events are accepted here");
    }
    let Some(pool) = state.store.payments_pool() else {
        return reply(StatusCode::SERVICE_UNAVAILABLE, "Test-mode storage needs PostgreSQL");
    };
    match record_event(pool, &event).await {
        Ok(Some(_)) => {
            let mut res = Json(json!({"received": true, "livemode": false})).into_response();
            res.headers_mut().insert(MODE_HEADER, HeaderValue::from_static("test"));
            res
        }
        Ok(None) => reply(StatusCode::BAD_REQUEST, "Invalid event"),
        Err(e) => {
            tracing::error!(error = %e, "Could not record a Stripe test-mode event");
            reply(StatusCode::SERVICE_UNAVAILABLE, "Test-mode storage unavailable")
        }
    }
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

fn user_id(value: &Value) -> Option<String> {
    text(value).filter(|s| uuid::Uuid::parse_str(s).is_ok())
}

/// Record one verified test-mode event. `Ok(None)` when it lacks an id or type;
/// `Ok(Some(false))` when it was already recorded.
pub(crate) async fn record_event(pool: &PgPool, event: &Value) -> Result<Option<bool>, sqlx::Error> {
    if event.get("livemode") != Some(&Value::Bool(false)) {
        return Ok(None);
    }
    let (Some(id), Some(kind)) = (text(&event["id"]), text(&event["type"])) else {
        return Ok(None);
    };
    let object = &event["data"]["object"];
    let object_type = text(&object["object"]);
    let object_id = text(&object["id"]);
    let customer = if object_type.as_deref() == Some("customer") {
        object_id.clone()
    } else {
        text(&object["customer"]).or_else(|| text(&object["customer"]["id"]))
    };
    let user = user_id(&object["client_reference_id"])
        .or_else(|| user_id(&object["metadata"]["user_id"]))
        .or_else(|| user_id(&object["subscription_details"]["metadata"]["user_id"]));
    let amount = ["amount_total", "amount_paid", "amount"]
        .iter()
        .find_map(|key| object[*key].as_i64());
    let currency = text(&object["currency"]);
    let created: Option<DateTime<Utc>> = event["created"]
        .as_i64()
        .and_then(|t| Utc.timestamp_opt(t, 0).single());

    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO stripe_test_events (event_id, livemode, event_type, zero_user_id, stripe_customer_id, \
         object_type, object_id, amount_cents, currency, stripe_created_at) \
         VALUES ($1, false, $2, $3, $4, $5, $6, $7, $8, $9) ON CONFLICT (event_id) DO NOTHING",
    )
    .bind(&id)
    .bind(&kind)
    .bind(&user)
    .bind(&customer)
    .bind(&object_type)
    .bind(&object_id)
    .bind(amount)
    .bind(&currency)
    .bind(created)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if inserted {
        if let (Some(user), Some(customer)) = (&user, &customer) {
            sqlx::query(
                "INSERT INTO stripe_test_customers (zero_user_id, stripe_customer_id, livemode) VALUES ($1, $2, false) \
                 ON CONFLICT (zero_user_id) DO UPDATE SET stripe_customer_id = EXCLUDED.stripe_customer_id, updated_at = NOW()",
            )
            .bind(user)
            .bind(customer)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(Some(inserted))
}

/// The test account's customer for a holder, if a test-mode event named one.
pub(crate) async fn customer_for(pool: &PgPool, user: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT stripe_customer_id FROM stripe_test_customers WHERE zero_user_id = $1 AND NOT livemode")
        .bind(user)
        .fetch_optional(pool)
        .await
}

/// One recorded test-mode event, for the readback page.
pub(crate) struct TestRecord {
    pub received_at: DateTime<Utc>,
    pub event_type: String,
    pub amount_cents: Option<i64>,
    pub currency: Option<String>,
}

/// The latest test-mode events for a holder or their test customer.
pub(crate) async fn recent(
    pool: &PgPool,
    user: &str,
    customer: Option<&str>,
    limit: i64,
) -> Result<Vec<TestRecord>, sqlx::Error> {
    let rows: Vec<(DateTime<Utc>, String, Option<i64>, Option<String>)> = sqlx::query_as(
        "SELECT received_at, event_type, amount_cents, currency FROM stripe_test_events \
         WHERE NOT livemode AND (zero_user_id = $1 OR ($2::TEXT IS NOT NULL AND stripe_customer_id = $2)) \
         ORDER BY received_at DESC, event_id LIMIT $3",
    )
    .bind(user)
    .bind(customer)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(received_at, event_type, amount_cents, currency)| TestRecord {
            received_at,
            event_type,
            amount_cents,
            currency,
        })
        .collect())
}

/// Minimal HTML escaping for values that came from Stripe.
pub(crate) fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::escape;

    #[test]
    fn escape_neutralises_markup() {
        assert_eq!(escape("<a href='x'>&\"</a>"), "&lt;a href=&#39;x&#39;&gt;&amp;&quot;&lt;/a&gt;");
    }
}
