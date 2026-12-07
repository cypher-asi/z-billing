//! Controllers for the two subscription mutations in zero-payments-server.
use super::{customers, pool, CompatError};
use crate::{handlers::subscriptions::ZosSubscribeRequest, AppState};
use axum::{http::StatusCode, Json};
use chrono::{DateTime, Utc};
use reqwest::{Client, Method};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

mod http;
pub(crate) use http::mutations;

#[cfg(test)]
mod tests;

const ORIGIN: &str = "https://api.stripe.com";
type Reply = Result<Json<Value>, CompatError>;

#[derive(Default, Deserialize)]
pub(crate) struct Cancel {
    #[serde(default, rename = "type")]
    kind: Kind,
}
#[derive(Default, Deserialize)]
enum Kind {
    #[default]
    ZERO,
    WILDER,
}
impl Cancel {
    pub(crate) fn kind(&self) -> &'static str {
        match self.kind {
            Kind::ZERO => "ZERO",
            Kind::WILDER => "WILDER",
        }
    }
}
fn invalid() -> CompatError {
    CompatError::new(
        StatusCode::BAD_REQUEST,
        "VALIDATION_ERROR",
        "Invalid subscription request",
    )
}
fn processor() -> CompatError {
    CompatError::new(
        StatusCode::BAD_GATEWAY,
        "STRIPE_ERROR",
        "Subscription operation failed",
    )
}
fn configured() -> CompatError {
    CompatError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "STRIPE_UNAVAILABLE",
        "Stripe is not configured",
    )
}
fn safe(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn billing_fields(body: &ZosSubscribeRequest) -> Result<Vec<(&'static str, &str)>, CompatError> {
    let mut fields = Vec::new();
    let details = &body.billing_details;
    if let Some(email) = details.email.as_deref() {
        if !email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && !domain.contains('@')
                && domain
                    .split_once('.')
                    .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
        }) || email.chars().any(char::is_whitespace)
        {
            return Err(invalid());
        }
        fields.push(("email", email));
    }
    if let Some(name) = details.name.as_deref() {
        fields.push(("name", name));
    }
    if let Some(address) = &details.address {
        let address = address.as_object().ok_or_else(invalid)?;
        for (key, param) in [
            ("line1", "address[line1]"),
            ("city", "address[city]"),
            ("state", "address[state]"),
            ("postal_code", "address[postal_code]"),
            ("country", "address[country]"),
        ] {
            if let Some(v) = address.get(key) {
                fields.push((param, v.as_str().ok_or_else(invalid)?));
            }
        }
    }
    Ok(fields)
}
struct Stripe<'a> {
    origin: &'a str,
    key: &'a str,
    client: Client,
}
impl<'a> Stripe<'a> {
    fn new(state: &'a AppState, origin: &'a str) -> Result<Self, CompatError> {
        Ok(Self {
            origin,
            key: state
                .config
                .stripe_api_key
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or_else(configured)?,
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(|_| processor())?,
        })
    }
    async fn call(
        &self,
        method: Method,
        path: &str,
        fields: &[(&str, &str)],
        key: Option<String>,
    ) -> Result<Value, CompatError> {
        let mut req = self
            .client
            .request(method, format!("{}/v1/{path}", self.origin))
            .bearer_auth(self.key)
            .header("Stripe-Version", crate::compat::STRIPE_VERSION);
        if !fields.is_empty() {
            req = req.form(fields)
        }
        if let Some(key) = key {
            req = req.header("Idempotency-Key", key)
        }
        let res = req.send().await.map_err(|_| processor())?;
        if !res.status().is_success() {
            return Err(processor());
        }
        res.json().await.map_err(|_| processor())
    }
}
fn timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(value?.as_i64().filter(|seconds| *seconds != 0)?, 0)
}
fn active(status: &str, end: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    status == "active"
        || (matches!(status, "canceled" | "cancelled") && end.is_some_and(|e| e > now))
}

pub(crate) async fn subscribe(state: &AppState, user: &str, body: &ZosSubscribeRequest) -> Reply {
    let price = std::env::var("STRIPE_ZERO_PRO_PRICE_ID")
        .ok()
        .filter(|p| !p.is_empty())
        .ok_or_else(configured)?;
    subscribe_at(state, user, body, ORIGIN, &price).await
}
async fn subscribe_at(
    state: &AppState,
    user: &str,
    body: &ZosSubscribeRequest,
    origin: &str,
    price: &str,
) -> Reply {
    let pm = &body.payment_method_id;
    if !safe(pm) {
        return Err(invalid());
    }
    // A native account can predate the compatibility customer mapping (for
    // example, the owner subsequently attached a card). Do not sell a second
    // ZERO subscription while an existing native subscription is on record.
    if let Ok(native_id) = Uuid::parse_str(user) {
        let has_native: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM accounts WHERE user_id=$1 AND subscription IS NOT NULL AND subscription <> 'null'::jsonb)",
        ).bind(native_id).fetch_one(pool(state)?).await?;
        if has_native {
            return Err(CompatError::new(
                StatusCode::CONFLICT,
                "EXISTING_SUBSCRIPTION",
                "A native subscription already exists for this account",
            ));
        }
    }
    let fields = billing_fields(body)?;
    let stripe = Stripe::new(state, origin)?;
    let customer = customers::ensure_with_details(state, user, origin, &fields).await?;
    if !safe(&customer) {
        return Err(processor());
    }
    let db = pool(state)?;
    // Reserve a generation in a separate commit. Never roll back the key when a
    // remote create succeeds but its reply (or the following local commit) is lost.
    sqlx::query("INSERT INTO compat_subscriptions(zero_user_id,type) VALUES($1,'ZERO') ON CONFLICT(zero_user_id,type) DO UPDATE SET operation_id=gen_random_uuid(), operation_started_at=now(), stripe_subscription_id=NULL, latest_payment_intent_id=NULL, status=NULL, cancelled_at=NULL, current_period_end=NULL, cancel_completed=false WHERE compat_subscriptions.status='incomplete_expired' OR (compat_subscriptions.status IN ('cancelled','canceled') AND COALESCE(compat_subscriptions.current_period_end,now())<=now())").bind(user).execute(db).await?;
    let mut tx = db.begin().await?;
    let (op,existing,status,fresh):(Uuid,Option<String>,Option<String>,bool)=sqlx::query_as("SELECT operation_id,stripe_subscription_id,status,operation_started_at > now()-interval '23 hours' FROM compat_subscriptions WHERE zero_user_id=$1 AND type='ZERO' FOR UPDATE").bind(user).fetch_one(&mut *tx).await?;
    let (id, status) = if let Some(id) = existing {
        (id, status.ok_or_else(processor)?)
    } else {
        if !fresh {
            return Err(CompatError::new(
                StatusCode::CONFLICT,
                "RECONCILIATION_REQUIRED",
                "Pending Stripe creation must be reconciled",
            ));
        }
        stripe
            .call(
                Method::POST,
                &format!("payment_methods/{pm}/attach"),
                &[("customer", &customer)],
                Some(format!("{op}:attach")),
            )
            .await?;
        stripe
            .call(
                Method::POST,
                &format!("customers/{customer}"),
                &[("invoice_settings[default_payment_method]", pm)],
                Some(format!("{op}:default")),
            )
            .await?;
        let sub = stripe
            .call(
                Method::POST,
                "subscriptions",
                &[
                    ("customer", &customer),
                    ("items[0][price]", price),
                    ("default_payment_method", pm),
                    ("payment_behavior", "default_incomplete"),
                    ("payment_settings[payment_method_types][0]", "card"),
                    (
                        "payment_settings[save_default_payment_method]",
                        "on_subscription",
                    ),
                ],
                Some(format!("{op}:create")),
            )
            .await?;
        let id = sub["id"]
            .as_str()
            .filter(|s| safe(s))
            .ok_or_else(processor)?;
        let status = sub["status"].as_str().ok_or_else(processor)?;
        let created = timestamp(sub.get("created")).ok_or_else(processor)?;
        sqlx::query("UPDATE compat_subscriptions SET stripe_subscription_id=$2,status=$3,subscribed_at=$4,current_period_end=$5 WHERE zero_user_id=$1 AND type='ZERO'").bind(user).bind(id).bind(status).bind(created).bind(timestamp(sub.pointer("/items/data/0/current_period_end"))).execute(&mut *tx).await?;
        (id.to_owned(), status.to_owned())
    };
    tx.commit().await?;
    let mut secret = None;
    for _ in 0..15 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let intent:Option<String>=sqlx::query_scalar("SELECT latest_payment_intent_id FROM compat_subscriptions WHERE zero_user_id=$1 AND type='ZERO' AND stripe_subscription_id=$2").bind(user).bind(&id).fetch_optional(db).await?.flatten();
        if let Some(pi) = intent {
            if !safe(&pi) {
                return Err(processor());
            }
            let payment = stripe
                .call(Method::GET, &format!("payment_intents/{pi}"), &[], None)
                .await?;
            if payment["customer"].as_str() != Some(&customer) {
                return Err(processor());
            }
            secret = payment["client_secret"].as_str().map(str::to_owned);
            break;
        }
    }
    Ok(Json(
        json!({"subscriptionId":id,"clientSecret":secret,"status":status}),
    ))
}

pub(crate) async fn cancel(state: &AppState, user: &str, body: &Cancel) -> Reply {
    cancel_at(state, user, body.kind(), ORIGIN).await
}
async fn cancel_at(state: &AppState, user: &str, kind: &str, origin: &str) -> Reply {
    if !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM compat_customers WHERE zero_user_id=$1)",
    )
    .bind(user)
    .fetch_one(pool(state)?)
    .await?
    {
        return Err(CompatError::new(
            StatusCode::BAD_REQUEST,
            "USER_NOT_FOUND",
            "User not found",
        ));
    }
    let mut tx = pool(state)?.begin().await?;
    let row:Option<(Option<String>,Option<String>,Option<DateTime<Utc>>,bool)>=sqlx::query_as("SELECT stripe_subscription_id,status,current_period_end,cancel_completed FROM compat_subscriptions WHERE zero_user_id=$1 AND type=$2 FOR UPDATE").bind(user).bind(kind).fetch_optional(&mut *tx).await?;
    if let Some((Some(id), Some(status), end, false)) = row {
        if active(&status, end, Utc::now()) {
            if !safe(&id) {
                return Err(processor());
            }
            let stripe = Stripe::new(state, origin)?;
            let path = format!("subscriptions/{id}");
            let sub = match stripe.call(Method::DELETE, &path, &[], None).await {
                Ok(sub) => sub,
                // A previous DELETE may have succeeded before our commit. Only
                // converge on a confirmed cancellation of this exact subscription.
                Err(err) => {
                    let sub = stripe.call(Method::GET, &path, &[], None).await?;
                    if sub["id"] != id || sub["status"] != "canceled" {
                        return Err(err);
                    }
                    sub
                }
            };
            sqlx::query("UPDATE compat_subscriptions SET status='cancelled',cancelled_at=$3,cancel_completed=true WHERE zero_user_id=$1 AND type=$2").bind(user).bind(kind).bind(timestamp(sub.get("canceled_at"))).execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    Ok(Json(json!({"cancelled":true})))
}
