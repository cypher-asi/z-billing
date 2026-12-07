//! Internal order journal. Recording a fulfillment result never contacts Stripe.
use std::sync::Arc;

use axum::{
    extract::{
        rejection::{JsonRejection, QueryRejection},
        Query, State,
    },
    http::StatusCode,
    routing::get,
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{
    auth::Internal,
    order_policy::{list_limit, select_filter, OrderFilter, OrderProduct, OrderStatus},
    pool, CompatError,
};
use crate::AppState;

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/internal/orders", get(list).post(record))
}

type Reply = Result<Json<Value>, CompatError>;

fn invalid(message: &'static str) -> CompatError {
    CompatError::new(StatusCode::BAD_REQUEST, "INVALID_REQUEST", message)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    zero_user_id: String,
    #[serde(flatten)]
    order: OrderInput,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrderInput {
    product: OrderProduct,
    stripe_payment_intent_id: String,
    amount_cents: i64,
    wallet_address: String,
    status: OrderStatus,
    transaction_hash: Option<String>,
    details: Option<Map<String, Value>>,
    error_code: Option<String>,
    error_message: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct Order {
    id: Uuid,
    user_id: Uuid,
    product: String,
    stripe_payment_intent_id: String,
    amount_cents: i64,
    wallet_address: String,
    status: String,
    transaction_hash: Option<String>,
    details: Option<Value>,
    error_code: Option<String>,
    error_message: Option<String>,
    delivered_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl OrderProduct {
    fn as_str(self) -> &'static str {
        match self {
            Self::Vehicle => "vehicle",
            Self::Pack => "pack",
            Self::Store => "store",
        }
    }
}
impl OrderStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Paid => "paid",
            Self::Delivered => "delivered",
            Self::Undelivered => "undelivered",
            Self::RefundFailed => "refund_failed",
            Self::Refunded => "refunded",
        }
    }
}

async fn record(
    _: Internal,
    State(state): State<Arc<AppState>>,
    body: Result<Json<Request>, JsonRejection>,
) -> Reply {
    let Json(Request {
        zero_user_id,
        order,
    }) = body.map_err(|_| invalid("Invalid order"))?;
    if zero_user_id.is_empty()
        || order.stripe_payment_intent_id.is_empty()
        || order.wallet_address.is_empty()
        || order.amount_cents < 0
        || order
            .error_code
            .as_ref()
            .is_some_and(|s| s.chars().count() > 50)
    {
        return Err(invalid("Invalid order"));
    }
    let db = pool(&state)?;
    let user =
        sqlx::query_scalar("SELECT billing_id FROM compat_customers WHERE zero_user_id = $1")
            .bind(zero_user_id)
            .fetch_optional(db)
            .await?
            .ok_or_else(|| {
                CompatError::new(
                    StatusCode::NOT_FOUND,
                    "USER_NOT_FOUND",
                    "No billing user for that zeroUserId",
                )
            })?;
    let mut tx = db.begin().await?;
    let row = upsert(&mut tx, user, &order).await?;
    tx.commit().await?;
    Ok(Json(json!({"order": row})))
}

async fn upsert(
    conn: &mut PgConnection,
    user: Uuid,
    order: &OrderInput,
) -> Result<Order, CompatError> {
    let row = sqlx::query_as::<_, Order>(r"
        INSERT INTO compat_orders AS o (user_id, product, stripe_payment_intent_id, amount_cents,
            wallet_address, status, transaction_hash, details, error_code, error_message, delivered_at)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10, CASE WHEN $6 = 'delivered' THEN clock_timestamp() END)
        ON CONFLICT (stripe_payment_intent_id) DO UPDATE SET
            status = excluded.status, updated_at = clock_timestamp(),
            transaction_hash = coalesce(nullif(excluded.transaction_hash,''), o.transaction_hash),
            details = coalesce(excluded.details, o.details),
            error_code = coalesce(nullif(excluded.error_code,''), o.error_code),
            error_message = coalesce(nullif(excluded.error_message,''), o.error_message),
            delivered_at = coalesce(o.delivered_at, excluded.delivered_at)
        WHERE CASE o.status WHEN 'paid' THEN 0 WHEN 'undelivered' THEN 1 WHEN 'delivered' THEN 2
                            WHEN 'refund_failed' THEN 2 WHEN 'refunded' THEN 3 END <= $11
        RETURNING o.*")
        .bind(user).bind(order.product.as_str()).bind(&order.stripe_payment_intent_id)
        .bind(order.amount_cents).bind(order.wallet_address.to_lowercase()).bind(order.status.as_str())
        .bind(&order.transaction_hash).bind(order.details.as_ref().map(sqlx::types::Json))
        .bind(&order.error_code).bind(&order.error_message).bind(i32::from(order.status.rank()))
        .fetch_optional(&mut *conn).await?;
    // PostgreSQL locked the conflicting row even if the rank predicate was false.
    // Read it before releasing that lock; a separate SELECT sees a concurrent insert.
    let row = match row {
        Some(row) => row,
        None => {
            sqlx::query_as("SELECT * FROM compat_orders WHERE stripe_payment_intent_id = $1")
                .bind(&order.stripe_payment_intent_id)
                .fetch_one(&mut *conn)
                .await?
        }
    };
    Ok(row)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Filters {
    zero_user_id: Option<String>,
    wallet_address: Option<String>,
    status: Option<OrderStatus>,
    limit: Option<usize>,
}

async fn list(
    _: Internal,
    State(state): State<Arc<AppState>>,
    query: Result<Query<Filters>, QueryRejection>,
) -> Reply {
    let Query(q) = query.map_err(|_| invalid("Invalid order query"))?;
    let filter = select_filter(
        q.zero_user_id.as_deref(),
        q.wallet_address.as_deref(),
        q.status,
    )
    .ok_or_else(|| invalid("one of zeroUserId, walletAddress or status is required"))?;
    let (predicate, value) = match &filter {
        OrderFilter::User(id) => (
            "user_id = (SELECT billing_id FROM compat_customers WHERE zero_user_id = $1)",
            *id,
        ),
        OrderFilter::Wallet(wallet) => ("wallet_address = $1", wallet.as_str()),
        OrderFilter::Status(status) => ("status = $1", status.as_str()),
    };
    let sql = format!(
        "SELECT * FROM compat_orders WHERE {predicate} ORDER BY created_at DESC, id DESC LIMIT $2"
    );
    if q.limit.is_some_and(|limit| !(1..=500).contains(&limit)) {
        return Err(invalid("limit must be between 1 and 500"));
    }
    let limit = i64::try_from(list_limit(q.limit)).expect("list_limit caps at 500");
    let orders: Vec<Order> = sqlx::query_as(&sql)
        .bind(value)
        .bind(limit)
        .fetch_all(pool(&state)?)
        .await?;
    Ok(Json(json!({"orders": orders})))
}

/// Record an order in the caller's claimed webhook transaction. `user` comes
/// from the Stripe customer mapping, never from intent metadata.
pub(super) async fn record_intent(
    conn: &mut PgConnection,
    user: Uuid,
    obj: &Value,
) -> Result<bool, CompatError> {
    let Some(metadata) = obj["metadata"].as_object() else {
        return Ok(false);
    };
    let (Some(intent), Some(amount), Some(wallet), Some(product)) = (
        obj["id"].as_str(),
        obj["amount"].as_i64(),
        metadata.get("walletAddress").and_then(Value::as_str),
        metadata.get("product"),
    ) else {
        return Ok(false);
    };
    let Ok(product) = OrderProduct::deserialize(product) else {
        return Ok(false);
    };
    if intent.is_empty() || wallet.is_empty() || amount < 0 {
        return Ok(false);
    }
    let mut details = metadata.clone();
    for key in ["userId", "product", "walletAddress"] {
        details.remove(key);
    }
    let order = OrderInput {
        product,
        stripe_payment_intent_id: intent.to_owned(),
        amount_cents: amount,
        wallet_address: wallet.to_owned(),
        status: OrderStatus::Paid,
        transaction_hash: None,
        details: Some(details),
        error_code: None,
        error_message: None,
    };
    upsert(conn, user, &order).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum_test::TestServer;
    use sqlx::PgPool;

    async fn dispatch_intent(state: &AppState, id: &str, pi: &Value) -> Result<bool, CompatError> {
        let event = serde_json::from_value(
            json!({"id":id,"type":"payment_intent.succeeded","data":{"object":pi}}),
        )
        .unwrap();
        crate::compat::stripe_events::dispatch(state, &event).await
    }

    #[sqlx::test(migrations = "../z-billing-store/migrations")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn journal_contract(db: PgPool) {
        let owner: Uuid = sqlx::query_scalar(
            "INSERT INTO compat_customers VALUES ('zero','cus_1') RETURNING billing_id",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO compat_customers VALUES ('other','cus_2')")
            .execute(&db)
            .await
            .unwrap();
        let state = Arc::new(AppState::new(
            Arc::new(z_billing_store::PgStore::new(db)),
            crate::ServiceConfig {
                payments_internal_token: Some("fixture".into()),
                ..Default::default()
            },
        ));
        let app = TestServer::new(routes().with_state(state.clone())).unwrap();
        let get = |query: &str| {
            app.get(&format!("/internal/orders{query}"))
                .add_header("X-Internal-Token", "fixture")
        };
        let post = |body: &Value| {
            app.post("/internal/orders")
                .add_header("X-Internal-Token", "fixture")
                .json(body)
        };
        app.get("/internal/orders")
            .await
            .assert_status_unauthorized();
        app.post("/internal/orders")
            .await
            .assert_status_unauthorized();
        let missing = get("").await;
        missing.assert_status_bad_request();
        missing.assert_json(&json!({"error":"INVALID_REQUEST","message":"one of zeroUserId, walletAddress or status is required"}));

        let mut pi = json!({"id":"pi_1", "amount":72, "amount_received":5, "customer":"cus_missing", "metadata":{"product":"pack","walletAddress":"W1","userId":"other","color":"blue"}});
        dispatch_intent(&state, "evt_unmapped", &pi).await.unwrap();
        get("?status=paid").await.assert_json(&json!({"orders":[]}));
        pi["customer"] = json!("cus_1");
        let (a, b) = tokio::join!(
            dispatch_intent(&state, "evt_a", &pi),
            dispatch_intent(&state, "evt_b", &pi)
        );
        a.unwrap();
        b.unwrap();
        let listed = get("?zeroUserId=zero&walletAddress=absent&status=refunded")
            .await
            .json::<Value>();
        let rows = listed["orders"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        let initial = &rows[0];
        assert_eq!(initial["userId"], json!(owner));
        assert_eq!(initial["amountCents"], 72);
        assert_eq!(initial["details"], json!({"color":"blue"}));
        assert_eq!(initial["walletAddress"], "w1");
        assert!(initial["deliveredAt"].is_null());

        let mut body = json!({"stripePaymentIntentId":"pi_1","zeroUserId":"unknown","product":"store","amountCents":0,"walletAddress":"OTHER","status":"delivered", "transactionHash":"hash","errorCode":"E","errorMessage":"msg", "details":{"new":1}});
        let missing = post(&body).await;
        missing.assert_status_not_found();
        missing.assert_json(
            &json!({"error":"USER_NOT_FOUND","message":"No billing user for that zeroUserId"}),
        );
        body["zeroUserId"] = json!("other");
        let delivered = post(&body).await.json::<Value>()["order"].clone();
        assert!(delivered["deliveredAt"].is_string());
        assert_eq!(delivered["details"], json!({"new":1}));
        for field in [
            "id",
            "userId",
            "product",
            "amountCents",
            "walletAddress",
            "createdAt",
        ] {
            assert_eq!(delivered[field], initial[field]);
        }
        body["status"] = json!("refund_failed");
        body["transactionHash"] = json!("");
        body["errorCode"] = Value::Null;
        body.as_object_mut().unwrap().remove("errorMessage");
        body["details"] = json!({});
        let equal_rank = post(&body).await.json::<Value>()["order"].clone();
        assert_eq!(equal_rank["status"], "refund_failed");
        assert_eq!(equal_rank["details"], json!({}));
        for field in [
            "deliveredAt",
            "transactionHash",
            "errorCode",
            "errorMessage",
        ] {
            assert_eq!(equal_rank[field], delivered[field]);
        }
        body["status"] = json!("undelivered");
        assert_eq!(post(&body).await.json::<Value>()["order"], equal_rank);
        body["status"] = json!("refunded");
        let (refund, replay) = tokio::join!(
            async { post(&body).await },
            dispatch_intent(&state, "evt_refund_race", &pi)
        );
        refund.assert_status_ok();
        replay.unwrap();
        let final_row = refund.json::<Value>()["order"].clone();
        assert_eq!(final_row["status"], "refunded");
        get("?walletAddress=W1&status=paid")
            .await
            .assert_json(&json!({"orders":[final_row]}));
        get("?zeroUserId=absent&walletAddress=W1")
            .await
            .assert_json(&json!({"orders":[]}));
    }
}
