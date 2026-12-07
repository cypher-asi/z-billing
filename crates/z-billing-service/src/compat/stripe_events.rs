//! Dispatch *signature-verified* Stripe events before the native account handler.
//! Unlike the legacy controller, a customer match alone neither publishes a PI
//! for client-secret polling nor activates ZERO. We require an expanded Stripe
//! invoice with the same customer and stored subscription. Unexpanded invoices
//! are deliberately dropped here; `invoice.payment_succeeded` handles payment.
use super::CompatError;
use crate::{handlers::webhooks::StripeWebhook, AppState};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{Postgres, Transaction};

const SOURCE: &str = "stripe-compat";
type Tx<'a> = Transaction<'a, Postgres>;

fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}
fn timestamp(v: Option<&Value>) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(v?.as_i64().filter(|seconds| *seconds != 0)?, 0)
}
fn invalid() -> CompatError {
    CompatError::new(
        StatusCode::BAD_REQUEST,
        "INVALID_EVENT",
        "Invalid subscription event",
    )
}

#[derive(sqlx::FromRow)]
struct Subscription {
    stripe_subscription_id: Option<String>,
    status: Option<String>,
    subscribed_at: Option<DateTime<Utc>>,
    current_period_end: Option<DateTime<Utc>>,
    cancel_completed: bool,
}
impl Subscription {
    fn cancelled(&self) -> bool {
        matches!(self.status.as_deref(), Some("canceled" | "cancelled"))
    }
    fn entitled(&self) -> bool {
        self.status.as_deref() == Some("active")
            || self.cancelled() && self.current_period_end.is_some_and(|e| e > Utc::now())
    }
}

enum Effect<'a> {
    Create,
    Update,
    Delete,
    Paid,
    Failed,
    Intent(&'a str),
}

pub(crate) async fn dispatch(state: &AppState, event: &StripeWebhook) -> Result<bool, CompatError> {
    let Some(db) = state.store.payments_pool() else {
        return Ok(false);
    };
    let obj = &event.data.object;
    let kind = event.event_type.as_str();
    if kind == "payment_intent.succeeded" {
        super::orders::record_intent(state, obj).await?;
    }
    let Some(customer) = text(&obj["customer"]).or_else(|| text(&obj["customer"]["id"])) else {
        return Ok(false);
    };
    let (effect, sub) = match kind {
        "customer.subscription.created" => (Effect::Create, text(&obj["id"])),
        "customer.subscription.updated" => (Effect::Update, text(&obj["id"])),
        "customer.subscription.deleted" => (Effect::Delete, text(&obj["id"])),
        "invoice.payment_succeeded" => (Effect::Paid, text(&obj["subscription"])),
        "invoice.payment_failed" => (Effect::Failed, text(&obj["subscription"])),
        "payment_intent.created" | "payment_intent.succeeded" => {
            let invoice = &obj["invoice"];
            let sub = (text(&invoice["customer"]) == Some(customer))
                .then(|| text(&invoice["subscription"]))
                .flatten();
            let Some(pi) = text(&obj["id"]) else {
                return Ok(false);
            };
            (
                if kind == "payment_intent.created" {
                    Effect::Intent(pi)
                } else {
                    Effect::Paid
                },
                sub,
            )
        }
        _ => return Ok(false),
    };
    if sub.is_none() && kind != "payment_intent.succeeded" {
        return Ok(false);
    }
    if event.id.is_empty() {
        return Err(invalid());
    }
    let mut tx = db.begin().await?;
    // Tentative claim: dropping this transaction on a non-match leaves native
    // dispatch free to claim exactly the same id. Concurrent deliveries wait.
    if sqlx::query(
        "INSERT INTO processed_webhooks(event_id,source) VALUES($1,$2) ON CONFLICT DO NOTHING",
    )
    .bind(&event.id)
    .bind(SOURCE)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 0
    {
        let source: String =
            sqlx::query_scalar("SELECT source FROM processed_webhooks WHERE event_id=$1")
                .bind(&event.id)
                .fetch_one(&mut *tx)
                .await?;
        return Ok(source == SOURCE);
    }
    let user: Option<String> = sqlx::query_scalar(
        "SELECT zero_user_id FROM compat_customers WHERE stripe_customer_id=$1 FOR UPDATE",
    )
    .bind(customer)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(user) = user else { return Ok(false) };
    let order = kind == "payment_intent.succeeded" && sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM compat_orders o JOIN compat_customers c ON c.billing_id=o.user_id WHERE c.zero_user_id=$1 AND o.stripe_payment_intent_id=$2)"
    ).bind(&user).bind(text(&obj["id"])).fetch_one(&mut *tx).await?;
    let Some(sub) = sub else {
        return finish_order(tx, order).await;
    };
    let row: Option<Subscription> = sqlx::query_as("SELECT stripe_subscription_id,status,subscribed_at,current_period_end,cancel_completed FROM compat_subscriptions WHERE zero_user_id=$1 AND type='ZERO' FOR UPDATE")
        .bind(&user).fetch_optional(&mut *tx).await?;
    let matched = row
        .as_ref()
        .and_then(|r| r.stripe_subscription_id.as_deref())
        == Some(sub);
    if !matched {
        if !matches!(effect, Effect::Create) {
            return finish_order(tx, order).await;
        }
        // Attaching a compat card doesn't transfer a native subscription.
        if obj.pointer("/metadata/user_id").and_then(text).is_some() || sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM accounts WHERE stripe_customer_id=$1 OR subscription->>'stripe_subscription_id'=$2) OR EXISTS(SELECT FROM compat_subscriptions WHERE stripe_subscription_id=$2)"
        ).bind(customer).bind(sub).fetch_one(&mut *tx).await? { return Ok(order) }
    }
    let sync = apply(&mut tx, &user, sub, obj, effect, row.as_ref(), matched).await?;
    if let Some(pro) = sync {
        // Serialize boolean writes under the owner lock. A retry of a failed
        // commit or ambiguous HTTP acknowledgement sets the same boolean.
        sync_pro(state, &user, pro).await;
    }
    tx.commit().await?;
    Ok(true)
}

async fn finish_order(tx: Tx<'_>, recorded: bool) -> Result<bool, CompatError> {
    if recorded {
        tx.commit().await?;
    }
    Ok(recorded)
}

async fn apply(
    tx: &mut Tx<'_>,
    user: &str,
    sub: &str,
    obj: &Value,
    effect: Effect<'_>,
    row: Option<&Subscription>,
    matched: bool,
) -> Result<Option<bool>, CompatError> {
    let end = timestamp(obj.pointer("/items/data/0/current_period_end"));
    let status = || {
        text(&obj["status"])
            .map(|s| if s == "canceled" { "cancelled" } else { s })
            .ok_or_else(invalid)
    };
    if matches!(effect, Effect::Create) {
        let created = timestamp(obj.get("created")).ok_or_else(invalid)?;
        if !matched
            && row
                .and_then(|r| r.subscribed_at)
                .is_some_and(|at| at >= created)
        {
            return Ok(None);
        }
        if matched && row.is_some_and(|r| r.status.is_some()) {
            // HTTP subscribe (or an update) already populated this generation.
            // Backfill the dates, but don't replay its initial status over it.
            sqlx::query("UPDATE compat_subscriptions SET subscribed_at=COALESCE(subscribed_at,$2), first_subscribed_at=COALESCE(first_subscribed_at,$2) WHERE zero_user_id=$1 AND type='ZERO'")
                .bind(user).bind(created).execute(&mut **tx).await?;
            return Ok(row.map(Subscription::entitled));
        }
        let status = status()?;
        sqlx::query("INSERT INTO compat_subscriptions(zero_user_id,type,stripe_subscription_id,status,subscribed_at,first_subscribed_at,current_period_end) VALUES($1,'ZERO',$2,$3,$4,$4,$5) ON CONFLICT(zero_user_id,type) DO UPDATE SET stripe_subscription_id=$2,status=$3,subscribed_at=$4,first_subscribed_at=COALESCE(compat_subscriptions.first_subscribed_at,$4),current_period_end=$5,latest_payment_intent_id=NULL,cancelled_at=NULL,cancel_completed=false")
            .bind(user).bind(sub).bind(status).bind(created).bind(end).execute(&mut **tx).await?;
        return Ok(Some(entitled(status, end)));
    }
    let row = row.ok_or_else(invalid)?;
    let (status, replace_end, deleted) = match effect {
        Effect::Create => unreachable!(),
        Effect::Update => {
            let status = status()?;
            if row.cancel_completed
                || (matches!(status, "incomplete" | "incomplete_expired") && row.entitled())
                || end
                    .zip(row.current_period_end)
                    .is_some_and(|(new, old)| new < old)
            {
                return Ok(None);
            }
            (status, true, false)
        }
        Effect::Delete => ("cancelled", true, true),
        Effect::Paid if !row.cancelled() => ("active", false, false),
        Effect::Failed if row.status.as_deref() == Some("active") => ("past_due", false, false),
        Effect::Paid | Effect::Failed => return Ok(None),
        Effect::Intent(pi) => {
            sqlx::query("UPDATE compat_subscriptions SET latest_payment_intent_id=$3 WHERE zero_user_id=$1 AND type='ZERO' AND stripe_subscription_id=$2").bind(user).bind(sub).bind(pi).execute(&mut **tx).await?;
            return Ok(None);
        }
    };
    sqlx::query("UPDATE compat_subscriptions SET status=$3,current_period_end=CASE WHEN $4 THEN $5 ELSE current_period_end END,cancelled_at=CASE WHEN $6 THEN COALESCE($7,cancelled_at,now()) ELSE cancelled_at END,cancel_completed=cancel_completed OR $6 WHERE zero_user_id=$1 AND type='ZERO' AND stripe_subscription_id=$2")
        .bind(user).bind(sub).bind(status).bind(replace_end).bind(end).bind(deleted).bind(timestamp(obj.get("canceled_at"))).execute(&mut **tx).await?;
    Ok((!matches!(effect, Effect::Failed)).then(|| entitled(status, end)))
}

fn entitled(status: &str, end: Option<DateTime<Utc>>) -> bool {
    status == "active" || status == "cancelled" && end.is_some_and(|e| e > Utc::now())
}

async fn sync_pro(state: &AppState, user: &str, pro: bool) {
    use std::time::Duration;

    #[cfg(not(test))]
    let delays = [Duration::from_secs(1), Duration::from_secs(2)];
    #[cfg(test)]
    let delays = [Duration::ZERO; 2];

    let (Some(url), Some(token)) = (
        &state.config.zos_api_url,
        &state.config.zos_api_internal_token,
    ) else {
        return;
    };
    let Ok(client) = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(5))
        .build()
    else {
        tracing::warn!("Could not initialize ZOS pro status notification client");
        return;
    };
    let endpoint = format!(
        "{}/internal/billing/pro-status-changed",
        url.trim_end_matches('/')
    );
    let mut backoff = delays.into_iter();
    loop {
        if client
            .post(&endpoint)
            .header("x-internal-token", token)
            .json(&serde_json::json!({"userId":user,"isZeroPro":pro}))
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
        {
            return;
        }
        let Some(delay) = backoff.next() else {
            tracing::warn!("ZOS pro status notification failed after three attempts");
            return;
        };
        tokio::time::sleep(delay).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use wiremock::{
        matchers::{body_json, header, method, path},
        Mock, MockServer, ResponseTemplate,
    };

    async fn deliver(s: &AppState, id: &str, ty: &str, obj: &Value) -> Result<bool, CompatError> {
        let event =
            serde_json::from_value(json!({"id":id,"type":ty,"data":{"object":obj}})).unwrap();
        dispatch(s, &event).await
    }

    #[sqlx::test(migrations = "../z-billing-store/migrations")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn failed_zos_notifications_do_not_roll_back_event(db: sqlx::PgPool) {
        let mock = MockServer::start().await;
        let state = AppState::new(
            Arc::new(z_billing_store::PgStore::new(db.clone())),
            crate::ServiceConfig {
                zos_api_url: Some(mock.uri()),
                zos_api_internal_token: Some("fixture".into()),
                ..Default::default()
            },
        );
        sqlx::query("INSERT INTO compat_customers(zero_user_id,stripe_customer_id) VALUES('owner','cus_one')").execute(&db).await.unwrap();
        Mock::given(method("POST"))
            .and(path("/internal/billing/pro-status-changed"))
            .and(header("x-internal-token", "fixture"))
            .and(body_json(json!({"userId":"owner","isZeroPro":true})))
            .respond_with(ResponseTemplate::new(503))
            .expect(3)
            .mount(&mock)
            .await;
        let sub =
            json!({"id":"sub_one","customer":"cus_one","created":1710000000,"status":"active"});
        let create = || deliver(&state, "evt_create", "customer.subscription.created", &sub);
        assert!(create().await.unwrap());
        mock.verify().await;
        let (status, source): (String, String) = sqlx::query_as(
            "SELECT s.status,w.source FROM compat_subscriptions s, processed_webhooks w WHERE s.zero_user_id='owner' AND s.type='ZERO' AND w.event_id='evt_create'",
        ).fetch_one(&db).await.unwrap();
        assert_eq!(status, "active");
        assert_eq!(source, SOURCE);
        assert!(create().await.unwrap()); // replay must not notify again
        assert_eq!(mock.received_requests().await.unwrap().len(), 3);
    }

    #[sqlx::test(migrations = "../z-billing-store/migrations")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn verified_subscription_lifecycle(db: sqlx::PgPool) {
        let mock = MockServer::start().await;
        let state = AppState::new(
            Arc::new(z_billing_store::PgStore::new(db.clone())),
            crate::ServiceConfig {
                zos_api_url: Some(mock.uri()),
                zos_api_internal_token: Some("fixture".into()),
                ..Default::default()
            },
        );
        sqlx::query("INSERT INTO compat_customers(zero_user_id,stripe_customer_id) VALUES('owner','cus_one'),('other','cus_other')").execute(&db).await.unwrap();
        for (pro, count) in [(true, 3), (false, 1)] {
            Mock::given(method("POST"))
                .and(path("/internal/billing/pro-status-changed"))
                .and(header("x-internal-token", "fixture"))
                .and(body_json(json!({"userId":"owner","isZeroPro":pro})))
                .respond_with(ResponseTemplate::new(200))
                .expect(count)
                .mount(&mock)
                .await;
        }
        let sub = json!({"id":"sub_one","customer":"cus_one","created":1710000000,"status":"active","items":{"data":[{"current_period_end":1910000000}]}});
        let create = || deliver(&state, "evt_1", "customer.subscription.created", &sub);
        let (a, b) = tokio::join!(create(), create());
        assert!(a.unwrap() && b.unwrap());
        let mut update = sub.clone();
        update["status"] = json!("incomplete_expired");
        assert!(
            deliver(&state, "evt_2", "customer.subscription.updated", &update)
                .await
                .unwrap()
        );
        update["status"] = json!("active");
        update["customer"] = json!("cus_other");
        assert!(!deliver(
            &state,
            "evt_other",
            "customer.subscription.updated",
            &update
        )
        .await
        .unwrap());
        let invoice = json!({"id":"in_1","customer":"cus_one","subscription":"sub_one"});
        assert!(deliver(&state, "evt_3", "invoice.payment_failed", &invoice)
            .await
            .unwrap());
        let status = || {
            sqlx::query_scalar::<_,String>("SELECT status FROM compat_subscriptions WHERE zero_user_id='owner' AND type='ZERO'").fetch_one(&db)
        };
        assert_eq!(status().await.unwrap(), "past_due");
        let mut pi = json!({"customer":"cus_one","id":"pi_1","invoice":"in_unrelated"});
        assert!(
            !deliver(&state, "evt_unrelated", "payment_intent.succeeded", &pi)
                .await
                .unwrap()
        );
        assert!(
            !deliver(&state, "evt_secret", "payment_intent.created", &pi)
                .await
                .unwrap()
        );
        assert_eq!(status().await.unwrap(), "past_due");
        let latest = || {
            sqlx::query_scalar::<_,Option<String>>("SELECT latest_payment_intent_id FROM compat_subscriptions WHERE zero_user_id='owner'").fetch_one(&db)
        };
        assert!(latest().await.unwrap().is_none());
        pi["invoice"] = invoice.clone();
        assert!(deliver(&state, "evt_4", "payment_intent.created", &pi)
            .await
            .unwrap());
        assert_eq!(latest().await.unwrap().as_deref(), Some("pi_1"));
        assert!(deliver(&state, "evt_5", "payment_intent.succeeded", &pi)
            .await
            .unwrap());
        assert_eq!(status().await.unwrap(), "active");
        assert!(
            deliver(&state, "evt_6", "invoice.payment_succeeded", &invoice)
                .await
                .unwrap()
        );
        let mut deleted = sub.clone();
        deleted["canceled_at"] = json!(1710000100);
        deleted["items"]["data"][0]["current_period_end"] = json!(1710000200);
        assert!(
            deliver(&state, "evt_7", "customer.subscription.deleted", &deleted)
                .await
                .unwrap()
        );
        assert!(
            deliver(&state, "evt_8", "invoice.payment_succeeded", &invoice)
                .await
                .unwrap()
        );
        assert!(
            deliver(&state, "evt_9", "customer.subscription.updated", &sub)
                .await
                .unwrap()
        );
        assert_eq!(status().await.unwrap(), "cancelled");
        let dates: (i64,i64,i64,i64) = sqlx::query_as("SELECT extract(epoch from subscribed_at)::bigint,extract(epoch from first_subscribed_at)::bigint,extract(epoch from cancelled_at)::bigint,extract(epoch from current_period_end)::bigint FROM compat_subscriptions WHERE zero_user_id='owner'").fetch_one(&db).await.unwrap();
        assert_eq!(dates, (1710000000, 1710000000, 1710000100, 1710000200));
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM processed_webhooks WHERE source='stripe-compat'"
            )
            .fetch_one(&db)
            .await
            .unwrap(),
            9
        );
    }
}
