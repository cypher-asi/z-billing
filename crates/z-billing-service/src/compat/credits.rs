//! Credit catalog, hosted checkout, and the ledger backing purchase history.

use std::{sync::Arc, time::Duration};

use axum::{
    extract::{rejection::JsonRejection, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;

use super::{auth::User, customers, pool, CompatError};
use crate::state::AppState;

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/credits/tiers", get(tiers))
        .route("/api/credits/checkout-session", post(checkout))
        .route("/api/credits/balance", get(history))
        .route("/api/credits/debit", post(debit_request))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Tier {
    id: &'static str,
    credits: i64,
    price_usd_cents: i64,
    label: String,
    #[serde(skip)]
    price_id: Option<String>,
}

fn label(credits: i64) -> String {
    let digits = credits.to_string();
    let mut name = String::new();
    for (i, c) in digits.char_indices() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            name.push(',');
        }
        name.push(c);
    }
    name.push_str(" Credits");
    name
}

fn catalog(mut var: impl FnMut(&str) -> Option<String>) -> Vec<Tier> {
    [
        ("basic", 550_000, 499),
        ("plus", 2_250_000, 1999),
        ("pro", 4_000_000, 3499),
    ]
    .into_iter()
    .filter_map(|(id, credits, price_usd_cents)| {
        let key = format!("STRIPE_CREDIT_TIER_{}_PRICE_ID", id.to_uppercase());
        let price_id = var(&key).filter(|s| !s.is_empty())?;
        Some(Tier {
            id,
            credits,
            price_usd_cents,
            label: label(credits),
            price_id: Some(price_id),
        })
    })
    .collect()
}

async fn tiers() -> Json<Value> {
    Json(public_tiers(&catalog(|k| std::env::var(k).ok())))
}

fn public_tiers(tiers: &[Tier]) -> Value {
    json!({"tiers": tiers})
}

// Like Zod's optional(): serde supplies the default only for an absent key.
// A present value (including null) must deserialize as the field's inner type.
fn present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

// Intentionally return fixed validation errors rather than reproducing the
// framework's per-field issue messages or exposing deserializer diagnostics.
fn invalid_checkout() -> CompatError {
    CompatError::new(
        StatusCode::BAD_REQUEST,
        "VALIDATION_ERROR",
        "Invalid checkout request",
    )
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Order {
    #[serde(default, deserialize_with = "present")]
    tier_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    credits: Option<i64>,
    #[serde(default, deserialize_with = "present")]
    return_url: Option<String>,
    #[serde(default, deserialize_with = "present")]
    cancel_url: Option<String>,
}

fn quote(order: &Order, tiers: &[Tier], rate: Option<&str>) -> Result<Tier, CompatError> {
    if order.tier_id.as_deref() == Some("")
        || order.credits.is_some_and(|n| n <= 0)
        || [&order.return_url, &order.cancel_url]
            .into_iter()
            .any(|url| {
                url.as_deref()
                    .is_some_and(|s| reqwest::Url::parse(s).is_err())
            })
    {
        return Err(invalid_checkout());
    }
    if let Some(id) = order.tier_id.as_deref() {
        return tiers.iter().find(|t| t.id == id).cloned().ok_or_else(|| {
            CompatError::new(
                StatusCode::BAD_REQUEST,
                "INVALID_TIER",
                format!("Unknown credit tier: {id}"),
            )
        });
    }
    let credits = order.credits.ok_or_else(invalid_checkout)?;
    if credits < 10_000 {
        return Err(CompatError::new(
            StatusCode::BAD_REQUEST,
            "INVALID_AMOUNT",
            "Minimum purchase is 10,000 credits",
        ));
    }
    if credits > 100_000_000 {
        return Err(CompatError::new(
            StatusCode::BAD_REQUEST,
            "INVALID_AMOUNT",
            "Maximum purchase is 100,000,000 credits",
        ));
    }
    let rate = match rate {
        None | Some("") => 550_000.0 / 499.0,
        Some(s) => s
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n > 0.0)
            .ok_or_else(invalid_rate)?,
    };
    let cents = (credits as f64 / rate).ceil().max(100.0);
    if cents >= i64::MAX as f64 {
        return Err(invalid_rate());
    }
    Ok(Tier {
        id: "custom",
        credits,
        price_usd_cents: cents as i64,
        label: label(credits),
        price_id: None,
    })
}

fn invalid_rate() -> CompatError {
    CompatError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL_ERROR",
        "Invalid credit pricing configuration",
    )
}

#[derive(Deserialize)]
struct Session {
    id: String,
    url: Option<String>,
}

async fn create_session(
    endpoint: &str,
    key: &str,
    customer: &str,
    q: &Tier,
    success_url: &str,
    cancel_url: &str,
) -> Result<Session, CompatError> {
    let mut form = vec![
        ("customer", customer.to_owned()),
        ("mode", "payment".into()),
        ("line_items[0][quantity]", "1".into()),
        (
            "payment_intent_data[setup_future_usage]",
            "off_session".into(),
        ),
        ("metadata[type]", "credits".into()),
        ("metadata[tierId]", q.id.into()),
        ("metadata[credits]", q.credits.to_string()),
        ("success_url", success_url.into()),
        ("cancel_url", cancel_url.into()),
    ];
    if let Some(price) = &q.price_id {
        form.push(("line_items[0][price]", price.clone()));
    } else {
        form.extend([
            ("line_items[0][price_data][currency]", "usd".into()),
            (
                "line_items[0][price_data][product_data][name]",
                q.label.clone(),
            ),
            (
                "line_items[0][price_data][unit_amount]",
                q.price_usd_cents.to_string(),
            ),
        ]);
    }
    let failed = || {
        CompatError::new(
            StatusCode::BAD_GATEWAY,
            "STRIPE_ERROR",
            "Checkout session creation failed",
        )
    };
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| failed())?
        .post(endpoint)
        .bearer_auth(key)
        .header("Stripe-Version", crate::compat::STRIPE_VERSION)
        .form(&form)
        .send()
        .await
        .map_err(|_| failed())?;
    if !response.status().is_success() {
        return Err(failed());
    }
    let session: Session = response.json().await.map_err(|_| failed())?;
    if session.id.is_empty() {
        return Err(failed());
    }
    Ok(session)
}

async fn checkout(
    State(state): State<Arc<AppState>>,
    User(user): User,
    body: Result<Json<Order>, JsonRejection>,
) -> Result<Json<Value>, CompatError> {
    let Json(order) = body.map_err(|_| invalid_checkout())?;
    let q = quote(
        &order,
        &catalog(|k| std::env::var(k).ok()),
        std::env::var("CREDITS_PER_USD_CENT").ok().as_deref(),
    )?;
    let key = state
        .config
        .stripe_api_key
        .as_deref()
        .filter(|k| !k.is_empty())
        .ok_or_else(|| {
            CompatError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "STRIPE_UNAVAILABLE",
                "Stripe is not configured",
            )
        })?;
    let customer = customers::ensure(&state, &user).await?;
    let success = order
        .return_url
        .or_else(|| std::env::var("CREDITS_CHECKOUT_SUCCESS_URL").ok())
        .unwrap_or_else(|| "https://zero.tech/credits/success".into());
    let cancel = order
        .cancel_url
        .or_else(|| std::env::var("CREDITS_CHECKOUT_CANCEL_URL").ok())
        .unwrap_or_else(|| "https://zero.tech/credits/cancel".into());
    let session = create_session(
        "https://api.stripe.com/v1/checkout/sessions",
        key,
        &customer,
        &q,
        &success,
        &cancel,
    )
    .await?;
    record_checkout(pool(&state)?, &session.id, &user, &customer, &q).await?;
    Ok(Json(
        json!({"checkoutUrl": session.url, "sessionId": session.id}),
    ))
}

async fn history(
    State(state): State<Arc<AppState>>,
    User(user): User,
) -> Result<Json<Value>, CompatError> {
    let db = pool(&state)?;
    let balance = balance(db, &user).await?;
    let purchases: Vec<Value> = sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
               'id', q.purchase_id, 'tierId', q.tier_id, 'credits', q.credit_units,
               'amountCents', q.amount_minor,
               'status', CASE WHEN l.session_id IS NULL THEN 'pending' ELSE 'fulfilled' END,
               'createdAt', to_char(q.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
           )
           FROM compat_credit_checkouts q LEFT JOIN compat_credit_ledger l USING (session_id)
           WHERE q.owner_id = $1 ORDER BY q.created_at, q.purchase_id"#,
    )
    .bind(&user)
    .fetch_all(db)
    .await?;
    Ok(Json(json!({"balance": balance, "purchases": purchases})))
}

#[derive(sqlx::FromRow)]
struct Quote {
    stripe_customer_id: Option<String>,
    owner_id: String,
    credit_units: i64,
    amount_minor: i64,
    currency: String,
}

/// Record the quote from the server-side catalog, before returning the checkout URL.
/// No quantity, owner, or price is taken from client input at fulfillment time.
async fn record_checkout(
    db: &PgPool,
    session_id: &str,
    owner: &str,
    customer: &str,
    q: &Tier,
) -> Result<(), CompatError> {
    sqlx::query("INSERT INTO compat_credit_checkouts (session_id, owner_id, credit_units, amount_minor, currency, stripe_customer_id, tier_id) VALUES ($1,$2,$3,$4,'usd',$5,$6)")
        .bind(session_id).bind(owner).bind(q.credits).bind(q.price_usd_cents).bind(customer).bind(q.id).execute(db).await?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Fulfillment {
    Credited,
    AlreadyCredited,
}

fn hidden_checkout() -> CompatError {
    CompatError::new(StatusCode::NOT_FOUND, "NOT_FOUND", "Checkout not found")
}

fn invalid_receipt() -> CompatError {
    CompatError::new(
        StatusCode::CONFLICT,
        "INVALID_CHECKOUT",
        "Payment does not match the credit checkout",
    )
}

impl Quote {
    fn verify<'a>(&self, session: &'a Value, caller: Option<&str>) -> Result<&'a str, CompatError> {
        if caller.is_some_and(|id| id != self.owner_id) {
            return Err(hidden_checkout());
        }
        if session["object"] != "checkout.session"
            || session["mode"] != "payment"
            || session["status"] != "complete"
            || session["payment_status"] != "paid"
            || session["currency"].as_str() != Some(self.currency.as_str())
            || session["amount_total"].as_i64() != Some(self.amount_minor)
            || match self.stripe_customer_id.as_deref() {
                Some(expected) => session["customer"].as_str() != Some(expected),
                None => session["client_reference_id"].as_str() != Some(self.owner_id.as_str()),
            }
        {
            return Err(invalid_receipt());
        }
        session["payment_intent"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(invalid_receipt)
    }
}

/// `session` must be the object from a signature-verified Stripe event or a
/// server-side Stripe retrieval, **never** a client-submitted receipt. Pass the
/// authenticated owner on user requests and `None` only for trusted webhooks.
pub(crate) async fn complete_checkout(
    state: &AppState,
    session: &Value,
    caller: Option<&str>,
) -> Result<Fulfillment, CompatError> {
    fulfill(pool(state)?, session, caller).await
}

async fn fulfill(
    db: &PgPool,
    session: &Value,
    caller: Option<&str>,
) -> Result<Fulfillment, CompatError> {
    let id = session["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid_receipt)?;
    let mut tx = db.begin().await?;
    let quote: Quote = sqlx::query_as("SELECT owner_id, credit_units, amount_minor, currency, stripe_customer_id FROM compat_credit_checkouts WHERE session_id=$1")
        .bind(id).fetch_optional(&mut *tx).await?.ok_or_else(hidden_checkout)?;
    let payment = quote.verify(session, caller)?;

    // Both session AND payment intent are unique. A retry is only successful
    // if it describes the exact same settlement; reusing either ID is not.
    let inserted = sqlx::query("INSERT INTO compat_credit_ledger (session_id, payment_intent, owner_id, credit_units) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING")
        .bind(id).bind(payment).bind(&quote.owner_id).bind(quote.credit_units)
        .execute(&mut *tx).await?.rows_affected();
    let outcome = if inserted == 1 {
        Fulfillment::Credited
    } else {
        let same: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM compat_credit_ledger WHERE session_id=$1 AND payment_intent=$2)")
            .bind(id).bind(payment).fetch_one(&mut *tx).await?;
        if !same {
            return Err(invalid_receipt());
        }
        Fulfillment::AlreadyCredited
    };
    tx.commit().await?;
    Ok(outcome)
}

// One statement gives both ledger sums the same PostgreSQL snapshot.
const BALANCE: &str = "SELECT (
    COALESCE((SELECT SUM(credit_units) FROM compat_credit_ledger WHERE owner_id=$1), 0)
    - COALESCE((SELECT SUM(amount) FROM compat_debits WHERE owner_id=$1), 0)
)::bigint";

pub(crate) async fn balance(db: &PgPool, user: &str) -> Result<i64, CompatError> {
    Ok(sqlx::query_scalar(BALANCE).bind(user).fetch_one(db).await?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DebitRequest {
    amount: i64,
    reason: String,
    #[serde(default, deserialize_with = "present")]
    zero_user_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    reference_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    metadata: Option<serde_json::Map<String, Value>>,
}

fn invalid_debit() -> CompatError {
    CompatError::new(
        StatusCode::BAD_REQUEST,
        "INVALID_REQUEST",
        "Invalid debit request",
    )
}

fn debit_owner(
    body: &mut DebitRequest,
    auth: super::auth::UserOrInternal,
) -> Result<String, CompatError> {
    if !(1..=100_000_000).contains(&body.amount)
        || !(1..=100).contains(&body.reason.encode_utf16().count())
        || body
            .reference_id
            .as_deref()
            .is_some_and(|s| s.encode_utf16().count() > 255)
    {
        return Err(invalid_debit());
    }
    match auth {
        super::auth::UserOrInternal::User(id) => Ok(id),
        super::auth::UserOrInternal::Internal => body
            .zero_user_id
            .take()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                CompatError::new(
                    StatusCode::BAD_REQUEST,
                    "MISSING_USER_ID",
                    "zeroUserId is required for internal service calls",
                )
            }),
    }
}

async fn debit_request(
    auth: super::auth::UserOrInternal,
    State(state): State<Arc<AppState>>,
    input: Result<Json<DebitRequest>, JsonRejection>,
) -> Result<Json<Value>, CompatError> {
    let Json(mut body) = input.map_err(|_| invalid_debit())?;
    let user = debit_owner(&mut body, auth)?;
    let db = pool(&state)?;
    let known: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM compat_customers WHERE zero_user_id=$1) OR EXISTS(SELECT 1 FROM compat_credit_checkouts WHERE owner_id=$1)")
        .bind(&user).fetch_one(db).await?;
    if !known {
        return Err(CompatError::new(
            StatusCode::BAD_REQUEST,
            "USER_NOT_FOUND",
            "User not found",
        ));
    }
    let metadata = body.metadata.map(Value::Object);
    let (transaction_id, balance) = debit(
        db,
        &user,
        body.amount,
        &body.reason,
        body.reference_id.as_deref().filter(|s| !s.is_empty()),
        metadata.as_ref(),
    )
    .await?;
    Ok(Json(
        json!({"success":true,"balance":balance,"transactionId":transaction_id}),
    ))
}

async fn debit(
    db: &PgPool,
    user: &str,
    amount: i64,
    reason: &str,
    reference: Option<&str>,
    metadata: Option<&Value>,
) -> Result<(uuid::Uuid, i64), CompatError> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    let current: i64 = sqlx::query_scalar(BALANCE)
        .bind(user)
        .fetch_one(&mut *tx)
        .await?;
    if let Some(reference) = reference {
        let prior = sqlx::query_scalar(
            "SELECT transaction_id FROM compat_debits WHERE owner_id=$1 AND reference_id=$2",
        )
        .bind(user)
        .bind(reference)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(id) = prior {
            tx.commit().await?;
            return Ok((id, current));
        }
    }
    if current < amount {
        return Err(CompatError::new(
            StatusCode::BAD_REQUEST,
            "INSUFFICIENT_CREDITS",
            format!("Insufficient credits: have {current}, need {amount}"),
        ));
    }
    let id = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO compat_debits (transaction_id,owner_id,amount,reason,reference_id,metadata) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(id).bind(user).bind(amount).bind(reason).bind(reference).bind(metadata)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok((id, current - amount))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[sqlx::test(migrations = "../z-billing-store/migrations")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn concurrent_spend_and_replay(db: PgPool) {
        assert_eq!(balance(&db, "alice").await.unwrap(), 0);
        sqlx::query("INSERT INTO compat_credit_ledger (owner_id,credit_units) VALUES ('alice',10),('bob',10)")
            .execute(&db).await.unwrap();
        let spend = |reference| debit(&db, "alice", 4, "usage", Some(reference), None);
        let (first, replay) = tokio::join!(spend("first"), spend("first"));
        let (id, remaining) = first.unwrap();
        assert_eq!(remaining, 6);
        assert_eq!(replay.unwrap(), (id, 6));
        let (a, b) = tokio::join!(spend("second"), spend("third"));
        match (a, b) {
            (Ok((_, 2)), Err(error)) | (Err(error), Ok((_, 2))) => {
                assert_eq!(error.1, "INSUFFICIENT_CREDITS");
            }
            other => panic!("unexpected spend results: {other:?}"),
        }
        assert_eq!(spend("first").await.unwrap(), (id, 2));
        assert_eq!(balance(&db, "alice").await.unwrap(), 2);
        let (bob_id, remaining) = debit(&db, "bob", 1, "usage", Some("first"), None)
            .await
            .unwrap();
        assert_ne!(bob_id, id);
        assert_eq!(remaining, 9);
        for mutation in [
            "UPDATE compat_debits SET amount=1",
            "DELETE FROM compat_debits",
            "TRUNCATE compat_debits",
        ] {
            assert!(sqlx::query(mutation).execute(&db).await.is_err());
        }
    }

    fn custom(credits: i64, rate: Option<&str>) -> Result<Tier, CompatError> {
        quote(
            &Order {
                credits: Some(credits),
                ..Order::default()
            },
            &[],
            rate,
        )
    }

    #[test]
    fn configured_catalog_is_ordered_and_hides_price_ids() {
        let all = catalog(|k| Some(format!("price_{k}")));
        assert_eq!(
            public_tiers(&all),
            json!({"tiers":[
                {"id":"basic", "credits":550000, "priceUsdCents":499, "label":"550,000 Credits"},
                {"id":"plus", "credits":2250000, "priceUsdCents":1999, "label":"2,250,000 Credits"},
                {"id":"pro", "credits":4000000, "priceUsdCents":3499, "label":"4,000,000 Credits"}
            ]})
        );
        let subset =
            catalog(|k| (k == "STRIPE_CREDIT_TIER_PLUS_PRICE_ID").then(|| "price_X".into()));
        assert_eq!(subset.len(), 1);
        assert_eq!(subset[0].id, "plus");
        let order = Order {
            tier_id: Some("pro".into()),
            ..Order::default()
        };
        assert_eq!(quote(&order, &subset, None).unwrap_err().1, "INVALID_TIER");
        assert_eq!(quote(&order, &all, None).unwrap().price_usd_cents, 3499);
    }

    #[test]
    fn checkout_validates_all_fields_before_selecting_a_tier() {
        let tiers = catalog(|_| Some("price".into()));
        let select = |value| {
            let order = serde_json::from_value(value).map_err(|_| invalid_checkout())?;
            quote(&order, &tiers, None)
        };
        let valid = json!({"tierId":"plus", "credits":1,
            "returnUrl":"https://example.org/done", "cancelUrl":"myapp://cancel"});
        assert_eq!(select(valid.clone()).unwrap().id, "plus");
        assert_eq!(select(json!({})).unwrap_err().1, "VALIDATION_ERROR");
        for (field, invalid) in [
            ("tierId", json!(null)),
            ("tierId", json!("")),
            ("tierId", json!(2)),
            ("credits", json!(null)),
            ("credits", json!(0)),
            ("credits", json!(-1)),
            ("credits", json!(1.5)),
            ("credits", json!("10000")),
            ("returnUrl", json!(null)),
            ("returnUrl", json!("/relative")),
            ("cancelUrl", json!(null)),
            ("cancelUrl", json!("https://")),
        ] {
            let mut input = valid.clone();
            input[field] = invalid;
            let err = select(input).unwrap_err();
            assert_eq!(
                (err.0, err.1),
                (StatusCode::BAD_REQUEST, "VALIDATION_ERROR"),
                "{field}"
            );
        }
    }

    #[test]
    fn debit_optional_fields_can_be_omitted_but_not_null() {
        let valid = json!({"amount":1,"reason":"x"});
        assert!(serde_json::from_value::<DebitRequest>(valid.clone()).is_ok());
        for field in ["zeroUserId", "referenceId", "metadata"] {
            let mut input = valid.clone();
            input[field] = Value::Null;
            assert!(
                serde_json::from_value::<DebitRequest>(input).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn internal_debit_requires_a_nonempty_owner() {
        for input in [
            json!({"amount":1,"reason":"x"}),
            json!({"amount":1,"reason":"x","zeroUserId":""}),
        ] {
            let mut body = serde_json::from_value(input).unwrap();
            let err =
                debit_owner(&mut body, super::super::auth::UserOrInternal::Internal).unwrap_err();
            assert_eq!(
                (err.0, err.1, err.2.as_str()),
                (
                    StatusCode::BAD_REQUEST,
                    "MISSING_USER_ID",
                    "zeroUserId is required for internal service calls"
                )
            );
        }
    }

    #[test]
    fn debit_length_bounds_count_utf16_code_units() {
        let validate = |reason: String, reference: String| {
            let mut body = serde_json::from_value(
                json!({"amount":1,"reason":reason,"referenceId":reference,"zeroUserId":"bob"}),
            )
            .unwrap();
            debit_owner(&mut body, super::super::auth::UserOrInternal::Internal)
        };
        assert_eq!(
            validate("😀".repeat(50), "😀".repeat(127) + "x").unwrap(),
            "bob"
        );
        for (reason, reference) in [
            (String::new(), String::new()),
            ("😀".repeat(50) + "x", String::new()),
            ("x".into(), "😀".repeat(128)),
        ] {
            assert_eq!(
                validate(reason, reference).unwrap_err().1,
                "INVALID_REQUEST"
            );
        }
    }

    #[test]
    fn custom_bounds_ceiling_and_floor() {
        assert_eq!(custom(9_999, None).unwrap_err().1, "INVALID_AMOUNT");
        assert_eq!(custom(100_000_001, None).unwrap_err().1, "INVALID_AMOUNT");
        assert_eq!(custom(10_000, None).unwrap().price_usd_cents, 100);
        assert_eq!(custom(550_001, None).unwrap().price_usd_cents, 500);
        assert_eq!(custom(100_001, Some("1000")).unwrap().price_usd_cents, 101);
        assert!(custom(100_000_000, None).is_ok());
    }

    #[tokio::test]
    async fn stripe_checkout_form_uses_only_quoted_item_and_customer() {
        use wiremock::{
            matchers::{header, method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/checkout/sessions"))
            .and(header("authorization", "Bearer fixture"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id":"cs_one", "url":"https://checkout.invalid"})),
            )
            .expect(2)
            .mount(&mock)
            .await;
        let endpoint = format!("{}/v1/checkout/sessions", mock.uri());
        for q in [
            custom(10_000, None).unwrap(),
            catalog(|_| Some("price_one".into())).remove(0),
        ] {
            let response = create_session(
                &endpoint,
                "fixture",
                "cus_one",
                &q,
                "https://ok.invalid",
                "https://cancel.invalid",
            )
            .await
            .unwrap();
            assert_eq!(response.id, "cs_one");
            let requests = mock.received_requests().await.unwrap();
            let request = requests.last().unwrap();
            let body = std::str::from_utf8(&request.body).unwrap();
            let url = reqwest::Url::parse(&format!("https://fixture.invalid/?{body}")).unwrap();
            let fields = url
                .query_pairs()
                .collect::<std::collections::BTreeMap<_, _>>();
            assert_eq!(fields["customer"], "cus_one");
            assert_eq!(fields["mode"], "payment");
            assert_eq!(
                fields["payment_intent_data[setup_future_usage]"],
                "off_session"
            );
            assert_eq!(fields["line_items[0][quantity]"], "1");
            assert_eq!(fields["metadata[type]"], "credits");
            assert_eq!(fields["metadata[tierId]"], q.id);
            assert_eq!(fields["metadata[credits]"], q.credits.to_string());
            assert_eq!(fields["success_url"], "https://ok.invalid");
            assert_eq!(fields["cancel_url"], "https://cancel.invalid");
            assert!(!fields.contains_key("client_reference_id"));
            if q.id == "custom" {
                assert_eq!(fields["line_items[0][price_data][currency]"], "usd");
                assert_eq!(fields["line_items[0][price_data][unit_amount]"], "100");
                assert_eq!(
                    fields["line_items[0][price_data][product_data][name]"],
                    "10,000 Credits"
                );
                assert!(!fields.contains_key("line_items[0][price]"));
            } else {
                assert_eq!(fields["line_items[0][price]"], "price_one");
                assert!(!fields.contains_key("line_items[0][price_data][currency]"));
            }
        }
    }

    #[sqlx::test(migrations = "../z-billing-store/migrations")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn history_is_owner_scoped_and_only_fulfillment_changes_balance(db: PgPool) {
        let state = Arc::new(AppState::new(
            Arc::new(z_billing_store::PgStore::new(db.clone())),
            crate::ServiceConfig::default(),
        ));
        let read = |owner: &str| history(State(state.clone()), User(owner.to_owned()));
        assert_eq!(
            read("alice").await.unwrap().0,
            json!({"balance":0, "purchases":[]})
        );
        let q = custom(10_000, None).unwrap();
        record_checkout(&db, "cs_a", "alice", "cus_a", &q)
            .await
            .unwrap();
        record_checkout(&db, "cs_b", "bob", "cus_b", &q)
            .await
            .unwrap();
        let pending = read("alice").await.unwrap().0;
        let purchases = pending["purchases"].as_array().unwrap();
        assert_eq!(purchases.len(), 1);
        let p = &purchases[0];
        uuid::Uuid::parse_str(p["id"].as_str().unwrap()).unwrap();
        chrono::DateTime::parse_from_rfc3339(p["createdAt"].as_str().unwrap()).unwrap();
        assert_eq!(
            p,
            &json!({"id":p["id"], "createdAt":p["createdAt"], "status":"pending", "credits":10_000, "tierId":"custom", "amountCents":100})
        );
        assert_eq!(pending["balance"], 0);
        sqlx::query("INSERT INTO compat_credit_ledger (session_id, payment_intent, owner_id, credit_units) VALUES ('cs_a','pi_a','alice',10000)")
            .execute(&db).await.unwrap();
        debit(&db, "alice", 100, "usage", None, None).await.unwrap();
        let settled = read("alice").await.unwrap().0;
        assert_eq!(settled["balance"], 9_900);
        assert_eq!(settled["purchases"][0]["status"], "fulfilled");
        assert_eq!(settled["purchases"][0]["id"], p["id"]);
        assert_eq!(read("bob").await.unwrap().0["balance"], 0);
    }

    fn receipt() -> Value {
        json!({"object":"checkout.session", "id":"cs_one", "mode":"payment", "status":"complete", "payment_status":"paid", "amount_total":500, "currency":"usd", "payment_intent":"pi_one", "client_reference_id":"alice"})
    }

    #[test]
    fn verifies_payment_and_owner_even_for_replays() {
        let quote = Quote {
            stripe_customer_id: None,
            owner_id: "alice".into(),
            credit_units: 8,
            amount_minor: 500,
            currency: "usd".into(),
        };
        let paid = receipt();
        assert_eq!(quote.verify(&paid, Some("alice")).ok(), Some("pi_one"));
        assert!(quote.verify(&paid, Some("bob")).is_err());
        for (key, wrong) in [
            ("object", json!("event")),
            ("mode", json!("subscription")),
            ("status", json!("open")),
            ("payment_status", json!("unpaid")),
            ("currency", json!("eur")),
            ("amount_total", json!(499)),
            ("amount_total", json!("500")),
            ("client_reference_id", json!("bob")),
            ("payment_intent", json!(null)),
        ] {
            let mut bad = paid.clone();
            bad[key] = wrong;
            assert!(
                quote.verify(&bad, None).is_err(),
                "accepted mismatched {key}"
            );
        }
    }

    // Run explicitly with an isolated local Postgres DATABASE_URL. No Stripe
    // credentials, requests or external payment infrastructure are involved.
    #[sqlx::test(migrations = "../z-billing-store/migrations")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn concurrent_replay_and_cross_checkout_reuse(db: PgPool) {
        let q = Tier {
            id: "custom",
            credits: 8,
            price_usd_cents: 500,
            label: label(8),
            price_id: None,
        };
        for id in ["cs_one", "cs_two"] {
            record_checkout(&db, id, "alice", "cus_alice", &q)
                .await
                .unwrap();
        }
        let mut paid = receipt();
        paid["customer"] = json!("cus_alice");
        paid.as_object_mut().unwrap().remove("client_reference_id");
        assert!(fulfill(&db, &paid, Some("bob")).await.is_err());
        let (a, b) = tokio::join!(
            fulfill(&db, &paid, Some("alice")),
            fulfill(&db, &paid, None)
        );
        assert!(matches!(
            (a, b),
            (Ok(Fulfillment::AlreadyCredited), Ok(Fulfillment::Credited))
                | (Ok(Fulfillment::Credited), Ok(Fulfillment::AlreadyCredited))
        ));
        let mut other = paid.clone();
        other["id"] = json!("cs_two");
        assert!(fulfill(&db, &other, None).await.is_err());
        let mut other = paid;
        other["payment_intent"] = json!("pi_two");
        assert!(fulfill(&db, &other, None).await.is_err());
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT SUM(credit_units)::bigint FROM compat_credit_ledger"
            )
            .fetch_one(&db)
            .await
            .unwrap(),
            8
        );
        assert!(
            sqlx::query("UPDATE compat_credit_ledger SET credit_units = 99")
                .execute(&db)
                .await
                .is_err()
        );
        assert!(sqlx::query("DELETE FROM compat_credit_ledger")
            .execute(&db)
            .await
            .is_err());
    }
}
