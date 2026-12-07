//! Owner operations only; scheduler execution is deliberately separate.
use super::{
    auth::User,
    autobuy_clock::{first_run, Frequency},
    customers,
    payment_methods::ensure_attached,
    pool, CompatError,
};
use crate::AppState;
use axum::{
    extract::{
        rejection::{JsonRejection, QueryRejection},
        Path, Query, State,
    },
    http::StatusCode,
    routing::{get, post},
    Extension, Json, Router,
};
use chrono::{DateTime, NaiveTime, SecondsFormat, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Value};
use sqlx::{FromRow, PgConnection};
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

type Reply = Result<Json<Value>, CompatError>;
type Body<T> = Result<Json<T>, JsonRejection>;
#[derive(Clone)]
struct StripeOrigin(String);

pub(crate) fn routes() -> Router<Arc<AppState>> {
    routes_at("https://api.stripe.com")
}
fn routes_at(origin: &str) -> Router<Arc<AppState>> {
    Router::new()
        .nest(
            "/api/wilder-packs/autobuys",
            Router::new()
                .route("/", get(list).post(create))
                .route("/:id", get(one).patch(update).delete(cancel))
                .route("/:id/pause", post(pause))
                .route("/:id/resume", post(resume))
                .route("/:id/cancel", post(cancel))
                .route("/:id/runs", get(history)),
        )
        .layer(Extension(StripeOrigin(origin.into())))
}
fn bad(code: &'static str, message: &'static str) -> CompatError {
    CompatError::new(StatusCode::BAD_REQUEST, code, message)
}
fn invalid() -> CompatError {
    bad("VALIDATION_ERROR", "Invalid autobuy request")
}
fn missing() -> CompatError {
    CompatError::new(
        StatusCode::NOT_FOUND,
        "AUTOBUY_NOT_FOUND",
        "Autobuy not found",
    )
}
fn duplicate() -> CompatError {
    CompatError::new(
        StatusCode::CONFLICT,
        "AUTOBUY_EXISTS",
        "An active or paused autobuy already exists",
    )
}
fn db_error(e: sqlx::Error) -> CompatError {
    if e.as_database_error()
        .and_then(sqlx::error::DatabaseError::constraint)
        == Some("wilder_autobuy_one_live_owner")
    {
        duplicate()
    } else {
        e.into()
    }
}
fn uuid(id: &str) -> Result<Uuid, CompatError> {
    Uuid::parse_str(id)
        .ok()
        .filter(|_| id.len() == 36)
        .ok_or_else(invalid)
}
fn env_int(key: &str, max: u32, default: u32) -> u32 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v <= max)
        .unwrap_or(default)
}
fn next(frequency: &str) -> Result<DateTime<Utc>, CompatError> {
    let frequency = match frequency {
        "daily" => Frequency::Daily,
        "weekly" => Frequency::Weekly,
        "monthly" => Frequency::Monthly,
        _ => return Err(invalid()),
    };
    let hour = env_int("WILDER_PACKS_DAILY_RESET_HOUR_UTC", 23, 0);
    let delay = env_int("WILDER_PACKS_AUTOBUY_DELAY_MINUTES", 59, 1);
    first_run(
        Utc::now(),
        NaiveTime::from_hms_opt(hour, 0, 0).unwrap(),
        Duration::from_secs(u64::from(delay) * 60),
        frequency,
    )
    .ok_or_else(invalid)
}
// Like Zod optional(): omission is allowed but an explicit null isn't.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Create {
    wallet_address: String,
    frequency: String,
    #[serde(default, deserialize_with = "present")]
    payment_type: Option<String>,
    #[serde(default, deserialize_with = "present")]
    email: Option<String>,
    #[serde(default, deserialize_with = "present")]
    budget_usd_cents: Option<i64>,
    #[serde(default, deserialize_with = "present")]
    payment_method_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    packs_per_period: Option<i32>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Patch {
    #[serde(default, deserialize_with = "present")]
    frequency: Option<String>,
    #[serde(default, deserialize_with = "present")]
    budget_usd_cents: Option<i64>,
    #[serde(default, deserialize_with = "present")]
    payment_method_id: Option<String>,
}
fn email_ok(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    let Some((_, tld)) = domain.rsplit_once('.') else {
        return false;
    };
    !local.is_empty()
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_'+.-".contains(&b))
        && domain.split('.').all(|s| {
            !s.is_empty()
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && tld.len() >= 2
        && tld.bytes().all(|b| b.is_ascii_alphabetic())
}
fn timestamp<S: Serializer>(v: &Option<DateTime<Utc>>, s: S) -> Result<S::Ok, S::Error> {
    v.map(|d| d.to_rfc3339_opts(SecondsFormat::Millis, true))
        .serialize(s)
}
fn budget<S: Serializer>(v: &Option<i64>, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_i64(v.unwrap_or(0))
}
#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
struct Autobuy {
    id: Uuid,
    wallet_address: String,
    #[serde(serialize_with = "budget")]
    budget_usd_cents: Option<i64>,
    frequency: String,
    payment_type: String,
    packs_per_period: Option<i32>,
    status: String,
    #[serde(serialize_with = "timestamp")]
    next_run_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "timestamp")]
    last_run_at: Option<DateTime<Utc>>,
    total_packs_purchased: i64,
    total_usd_spent_cents: i64,
    #[serde(serialize_with = "timestamp")]
    created_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "timestamp")]
    updated_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "timestamp")]
    paused_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "timestamp")]
    cancelled_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    stripe_customer_id: Option<String>,
}
fn single(a: Autobuy) -> Json<Value> {
    Json(json!({"autobuy":a}))
}
async fn create(
    User(owner): User,
    State(state): State<Arc<AppState>>,
    Extension(origin): Extension<StripeOrigin>,
    body: Body<Create>,
) -> Result<(StatusCode, Json<Value>), CompatError> {
    let Json(b) = body.map_err(|_| invalid())?;
    if !b
        .wallet_address
        .strip_prefix("0x")
        .is_some_and(|s| s.len() == 40 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        || b.budget_usd_cents.is_some_and(|n| n < 100)
        || b.packs_per_period.is_some_and(|n| !(1..=10).contains(&n))
        || b.email.as_deref().is_some_and(|e| !email_ok(e))
    {
        return Err(invalid());
    }
    let due = next(&b.frequency)?;
    let kind = b.payment_type.as_deref().unwrap_or("card");
    let (email, budget, pm, packs) = match kind {
        "card"
            if b.email.is_some()
                && b.budget_usd_cents.is_some()
                && b.payment_method_id.as_ref().is_some_and(|s| !s.is_empty()) =>
        {
            (b.email, b.budget_usd_cents, b.payment_method_id, None)
        }
        "wild" if b.packs_per_period.is_some() => (None, None, None, b.packs_per_period),
        _ => return Err(invalid()),
    };
    let db = pool(&state)?;
    let customer = if let Some(email) = email.as_deref() {
        if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM wilder_packs_autobuys WHERE zero_user_id=$1 AND status IN ('active','paused'))").bind(&owner).fetch_one(db).await? {return Err(duplicate());}
        Some(customers::ensure_with_details(&state, &owner, &origin.0, &[("email", email)]).await?)
    } else {
        None
    };
    let mut tx = db.begin().await?;
    sqlx::query("INSERT INTO compat_customers(zero_user_id) VALUES ($1) ON CONFLICT (zero_user_id) DO NOTHING").bind(&owner).execute(&mut *tx).await?;
    let row=sqlx::query_as("INSERT INTO wilder_packs_autobuys(zero_user_id,wallet_address,frequency,payment_type,email,budget_usd_cents,payment_method_id,packs_per_period,next_run_at,stripe_customer_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING *").bind(owner).bind(b.wallet_address).bind(b.frequency).bind(kind).bind(email).bind(budget).bind(&pm).bind(packs).bind(due).bind(&customer).fetch_one(&mut *tx).await.map_err(db_error)?;
    if let (Some(pm), Some(customer)) = (pm, customer) {
        ensure_attached(&state, &origin.0, &pm, &customer).await?;
    }
    tx.commit().await?;
    Ok((StatusCode::CREATED, single(row)))
}
async fn list(User(owner): User, State(state): State<Arc<AppState>>) -> Reply {
    let rows=sqlx::query_as::<_,Autobuy>("SELECT * FROM wilder_packs_autobuys WHERE zero_user_id=$1 ORDER BY created_at DESC,id DESC").bind(owner).fetch_all(pool(&state)?).await?;
    Ok(Json(json!({"autobuys":rows})))
}
async fn one(
    User(owner): User,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Reply {
    Ok(single(
        sqlx::query_as("SELECT * FROM wilder_packs_autobuys WHERE zero_user_id=$1 AND id=$2")
            .bind(owner)
            .bind(uuid(&id)?)
            .fetch_optional(pool(&state)?)
            .await?
            .ok_or_else(missing)?,
    ))
}
async fn locked(conn: &mut PgConnection, owner: &str, id: Uuid) -> Result<Autobuy, CompatError> {
    sqlx::query_as("SELECT * FROM wilder_packs_autobuys WHERE zero_user_id=$1 AND id=$2 FOR UPDATE")
        .bind(owner)
        .bind(id)
        .fetch_optional(conn)
        .await?
        .ok_or_else(missing)
}
async fn update(
    User(owner): User,
    State(state): State<Arc<AppState>>,
    Extension(origin): Extension<StripeOrigin>,
    Path(id): Path<String>,
    body: Body<Patch>,
) -> Reply {
    let Json(b) = body.map_err(|_| invalid())?;
    if b.budget_usd_cents.is_some_and(|n| n < 100) {
        return Err(invalid());
    }
    let due = b.frequency.as_deref().map(next).transpose()?;
    let mut tx = pool(&state)?.begin().await?;
    let row = locked(&mut tx, &owner, uuid(&id)?).await?;
    if row.status == "cancelled" {
        return Err(bad(
            "AUTOBUY_CANCELLED",
            "Cannot update a cancelled autobuy",
        ));
    }
    let card = row.payment_type == "card";
    if let (Some(customer), Some(pm)) = (&row.stripe_customer_id, &b.payment_method_id) {
        ensure_attached(&state, &origin.0, pm, customer).await?;
    }
    let row=sqlx::query_as("UPDATE wilder_packs_autobuys SET frequency=coalesce($2,frequency), next_run_at=CASE WHEN $2 IS DISTINCT FROM frequency THEN coalesce($3,next_run_at) ELSE next_run_at END, budget_usd_cents=coalesce($4,budget_usd_cents), payment_method_id=coalesce($5,payment_method_id), updated_at=now() WHERE id=$1 RETURNING *").bind(row.id).bind(b.frequency).bind(due).bind(b.budget_usd_cents.filter(|_|card)).bind(b.payment_method_id.filter(|_|card)).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(single(row))
}
enum Action {
    Pause,
    Resume,
    Cancel,
}
async fn transition(state: Arc<AppState>, owner: String, id: String, action: Action) -> Reply {
    let mut tx = pool(&state)?.begin().await?;
    let row = locked(&mut tx, &owner, uuid(&id)?).await?;
    let mut q=match action {
        Action::Pause if row.status=="active"=>sqlx::query_as("UPDATE wilder_packs_autobuys SET status='paused', paused_at=now(),updated_at=now() WHERE id=$1 RETURNING *"),
        Action::Pause=>return Err(bad("AUTOBUY_NOT_ACTIVE","Autobuy is not active")),
        Action::Cancel if row.status!="cancelled"=>sqlx::query_as("UPDATE wilder_packs_autobuys SET status='cancelled',cancelled_at=now(),updated_at=now() WHERE id=$1 RETURNING *"),
        Action::Cancel=>return Err(bad("AUTOBUY_ALREADY_CANCELLED","Autobuy is already cancelled")),
        Action::Resume if matches!(row.status.as_str(),"paused"|"failed")=>sqlx::query_as("UPDATE wilder_packs_autobuys SET status='active',paused_at=NULL,next_run_at=$2,consecutive_failures=0,retry_count=0,updated_at=now() WHERE id=$1 RETURNING *"),
        Action::Resume=>return Err(bad("AUTOBUY_NOT_PAUSED","Autobuy is not paused or failed")),
    }.bind(row.id);
    if matches!(action, Action::Resume) {
        q = q.bind(next(&row.frequency)?);
    }
    let row = q.fetch_one(&mut *tx).await.map_err(db_error)?;
    tx.commit().await?;
    Ok(single(row))
}
async fn pause(
    User(owner): User,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Reply {
    transition(state, owner, id, Action::Pause).await
}
async fn resume(
    User(owner): User,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Reply {
    transition(state, owner, id, Action::Resume).await
}
async fn cancel(
    User(owner): User,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Reply {
    transition(state, owner, id, Action::Cancel).await
}
#[derive(Deserialize)]
struct Page {
    limit: Option<i64>,
}
#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
struct Run {
    id: Uuid,
    status: String,
    wild_price_usd: Option<String>,
    packs_requested: Option<i32>,
    packs_purchased: Option<i32>,
    amount_charged_cents: Option<i64>,
    stripe_payment_intent_id: Option<String>,
    blockchain_tx_hash: Option<String>,
    error_code: Option<String>,
    error_message: Option<String>,
    #[serde(serialize_with = "timestamp")]
    created_at: Option<DateTime<Utc>>,
}
async fn history(
    User(owner): User,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    query: Result<Query<Page>, QueryRejection>,
) -> Reply {
    let limit = query.map_err(|_| invalid())?.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err(invalid());
    }
    let id = uuid(&id)?;
    let db = pool(&state)?;
    if !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM wilder_packs_autobuys WHERE id=$1 AND zero_user_id=$2)",
    )
    .bind(id)
    .bind(&owner)
    .fetch_one(db)
    .await?
    {
        return Err(missing());
    }
    let rows=sqlx::query_as::<_,Run>("SELECT r.* FROM wilder_packs_autobuy_runs r JOIN wilder_packs_autobuys a ON a.id=r.autobuy_id WHERE a.id=$1 AND a.zero_user_id=$2 ORDER BY r.created_at DESC,r.id DESC LIMIT $3").bind(id).bind(owner).bind(limit).fetch_all(db).await?;
    Ok(Json(json!({"runs":rows})))
}

#[cfg(test)]
mod tests;
