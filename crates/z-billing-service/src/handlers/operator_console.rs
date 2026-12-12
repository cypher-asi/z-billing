//! Live operator console API: the workflow catalog and its actions.
//!
//! - `GET /operator/api/workflows`: the live workflow catalog.
//! - `POST /operator/api/actions/:id`: run one workflow. The body is exactly
//!   `{"confirm":false}` for a read or `{"confirm":true}` for a write.
//!
//! Every route takes the [`Operator`] check first, so callers get the same
//! 401/403/503 answers as `GET /operator/api/session` before anything else is
//! read. Nothing the browser sends selects an account, an amount or a price:
//! each workflow acts on the operator's own native account (the zero sign in
//! identity), with fixed offers. Writes use live Stripe only. A key that is not
//! live, a missing return URL, price or webhook secret refuses the action with
//! 503 and names the missing variable. See docs/operator-console-live.md.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use z_billing_core::{Account, UserId};

use crate::operator_access::{no_store, Operator};
use crate::state::AppState;
use crate::stripe::client::LiveCheckout;
use crate::stripe::StripeClient;

/// Header naming the Stripe mode of every console answer.
pub(crate) const MODE_HEADER: &str = "x-zpay-stripe-mode";
/// Largest accepted action body.
const MAX_BODY: usize = 256;
/// Ledger rows shown by the transactions readback.
const TRANSACTION_ROWS: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Read,
    Write,
}

/// One catalog entry, in the shape the console validates.
#[derive(Serialize)]
struct Workflow {
    id: &'static str,
    title: &'static str,
    category: &'static str,
    kind: Kind,
    description: &'static str,
    evidence: &'static str,
    routes: &'static [&'static str],
}

const ACTION: &[&str] = &["POST /operator/api/actions/:id"];

const CATALOG: &[Workflow] = &[
    Workflow {
        id: "live-account",
        title: "Read my live billing account",
        category: "Accounts",
        kind: Kind::Read,
        description: "Reads the native billing account of the signed-in operator (plan, balance, subscription, linked Stripe customer) from production. Read only: no grants are applied.",
        evidence: "Store::get_account for the operator's zero sign in identity; crates/z-billing-service/src/handlers/operator_console.rs.",
        routes: ACTION,
    },
    Workflow {
        id: "live-transactions",
        title: "Read my latest ledger entries",
        category: "Credits",
        kind: Kind::Read,
        description: "Lists the 10 most recent production ledger entries of the operator's own account. Read only.",
        evidence: "Store::list_transactions_by_user for the operator's identity; crates/z-billing-service/src/handlers/operator_console.rs.",
        routes: ACTION,
    },
    Workflow {
        id: "live-readiness",
        title: "Check live billing settings",
        category: "Operations",
        kind: Kind::Read,
        description: "Shows which settings the live actions need are present, by name only (no values): STRIPE_API_KEY (live mode), STRIPE_WEBHOOK_SECRET, the Pro price and FRONTEND_URL, plus the plan-to-product mapping zpay found in live Stripe (product and price ids, no secrets).",
        evidence: "ServiceConfig, the Stripe client mode and the live plan products (stripe/plans.rs); crates/z-billing-service/src/handlers/operator_console.rs.",
        routes: ACTION,
    },
    Workflow {
        id: "live-credit-purchase",
        title: "Buy USD 5.00 of credits (live Stripe)",
        category: "Credits",
        kind: Kind::Write,
        description: "Opens a live Stripe Checkout for a one-time USD 5.00 payment that adds 500 credit cents to the operator's own account. Real money: nothing is charged until you confirm on Stripe, and the signed Stripe webhook credits the account. Creates the account's live Stripe customer if it has none.",
        evidence: "StripeClient::live_checkout (stripe/client/live.rs): live key only, session must come back livemode=true, USD 5.00, this customer; settled by POST /webhooks/stripe.",
        routes: ACTION,
    },
    Workflow {
        id: "live-pro-subscription",
        title: "Subscribe to Pro, USD 20.00 monthly (live Stripe)",
        category: "Subscriptions",
        kind: Kind::Write,
        description: "Opens a live Stripe Checkout for Pro at USD 20.00 today and every month until cancelled, for the operator's own account. Real money and a recurring charge: cancel in the Customer Portal to stop renewal. Refused if the account already has a subscription.",
        evidence: "StripeClient::live_checkout with the default price of the live product tagged zpay_plan=pro, checked at Stripe as an active live USD 20 monthly price; settled by POST /webhooks/stripe.",
        routes: ACTION,
    },
    Workflow {
        id: "live-billing-portal",
        title: "Open my Stripe Customer Portal (live)",
        category: "Subscriptions",
        kind: Kind::Write,
        description: "Opens the live Stripe Customer Portal for the operator's own Stripe customer, to see invoices, change the card or cancel Pro at period end. Changes made there are real.",
        evidence: "StripeClient::live_portal (stripe/client/live.rs): live key only, the session must come back livemode=true for this customer on billing.stripe.com.",
        routes: ACTION,
    },
];

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/operator/api/workflows", get(workflows))
        .route("/operator/api/actions/:id", post(action))
}

/// Mark a console answer: private, uncacheable, and labelled live mode.
fn live(response: Response) -> Response {
    let mut response = no_store(response);
    response
        .headers_mut()
        .insert(MODE_HEADER, HeaderValue::from_static("live"));
    response
}

async fn workflows(_operator: Operator) -> Response {
    live(Json(CATALOG).into_response())
}

/// A refused or failed action: `{"error": code, "message": text}`.
#[derive(Debug)]
struct Fail {
    status: StatusCode,
    code: &'static str,
    message: String,
}

fn fail(status: StatusCode, code: &'static str, message: impl Into<String>) -> Fail {
    Fail {
        status,
        code,
        message: message.into(),
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        live((self.status, Json(json!({"error": self.code, "message": self.message}))).into_response())
    }
}

/// A completed action, in the shape the console verifies.
#[derive(Serialize)]
struct Done {
    status: String,
    evidence: String,
    mode: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

fn done(status: impl Into<String>, evidence: impl Into<String>, url: Option<String>) -> Response {
    live(
        Json(Done {
            status: status.into(),
            evidence: evidence.into(),
            mode: "live",
            url,
        })
        .into_response(),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    confirm: bool,
}

fn confirmation(headers: &HeaderMap, body: &[u8]) -> Result<bool, Fail> {
    let json_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().to_ascii_lowercase())
        .is_some_and(|v| v == "application/json" || v == "application/json; charset=utf-8" || v == "application/json;charset=utf-8");
    if !json_type {
        return Err(fail(StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type", "Expected application/json."));
    }
    if body.len() > MAX_BODY {
        return Err(fail(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", "The action body is too large."));
    }
    serde_json::from_slice::<Confirmation>(body)
        .map(|c| c.confirm)
        .map_err(|_| fail(StatusCode::BAD_REQUEST, "bad_request", "Expected exactly {\"confirm\":true} or {\"confirm\":false}."))
}

async fn action(
    operator: Operator,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(workflow) = CATALOG.iter().find(|w| w.id == id) else {
        return fail(StatusCode::NOT_FOUND, "unknown_workflow", "No live workflow has this id.").into_response();
    };
    let confirm = match confirmation(&headers, &body) {
        Ok(confirm) => confirm,
        Err(refused) => return refused.into_response(),
    };
    match (workflow.kind, confirm) {
        (Kind::Read, false) | (Kind::Write, true) => {}
        (Kind::Read, true) => {
            return fail(StatusCode::CONFLICT, "confirm_mismatch", "Reads take {\"confirm\":false}.").into_response();
        }
        (Kind::Write, false) => {
            return fail(StatusCode::CONFLICT, "confirmation_required", "Live actions need explicit confirmation.").into_response();
        }
    }
    let account = UserId::from_uuid(operator.identity_id);
    tracing::info!(
        operator = %operator.identity_id,
        workflow = workflow.id,
        "operator console action"
    );
    let result = match workflow.id {
        "live-account" => read_account(&state, &account),
        "live-transactions" => read_transactions(&state, &account),
        "live-readiness" => Ok(readiness(&state).await),
        "live-credit-purchase" => checkout(&state, &account, false).await,
        "live-pro-subscription" => checkout(&state, &account, true).await,
        "live-billing-portal" => portal(&state, &account).await,
        _ => Err(fail(StatusCode::NOT_FOUND, "unknown_workflow", "No live workflow has this id.")),
    };
    if let Err(ref refused) = result {
        tracing::warn!(
            operator = %operator.identity_id,
            workflow = workflow.id,
            status = refused.status.as_u16(),
            code = refused.code,
            "operator console action refused"
        );
    }
    result.unwrap_or_else(IntoResponse::into_response)
}

fn snake<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".into())
}

fn store_unavailable(error: impl std::fmt::Display) -> Fail {
    tracing::error!(%error, "operator console could not read the billing store");
    fail(StatusCode::SERVICE_UNAVAILABLE, "store_unavailable", "The billing store could not be read.")
}

fn load_account(state: &AppState, account: &UserId) -> Result<Option<Account>, Fail> {
    state.store.get_account(account).map_err(store_unavailable)
}

fn read_account(state: &AppState, id: &UserId) -> Result<Response, Fail> {
    let Some(account) = load_account(state, id)? else {
        return Ok(done(
            "No billing account",
            format!("No native billing account exists for identity {id}. A live purchase creates it."),
            None,
        ));
    };
    let subscription = account.subscription.as_ref().map_or_else(
        || "none".to_owned(),
        |s| {
            format!(
                "{} {} until {}",
                snake(&s.plan),
                snake(&s.status),
                s.current_period_end.to_rfc3339()
            )
        },
    );
    let customer = if account.stripe_customer_id.is_some() { "linked" } else { "none" };
    Ok(done(
        "Account read",
        format!(
            "Account {id}: plan={}, balance={} cents, subscription={subscription}, Stripe customer={customer}.",
            snake(&account.current_plan()),
            account.balance_cents
        ),
        None,
    ))
}

fn read_transactions(state: &AppState, id: &UserId) -> Result<Response, Fail> {
    let rows = state
        .store
        .list_transactions_by_user(id, TRANSACTION_ROWS, 0)
        .map_err(store_unavailable)?;
    if rows.is_empty() {
        return Ok(done("No ledger entries", format!("Account {id} has no ledger entries."), None));
    }
    let list = rows
        .iter()
        .map(|t| {
            format!(
                "{} {} {:+} cents (balance {})",
                t.created_at.to_rfc3339(),
                snake(&t.transaction_type),
                t.amount_cents,
                t.balance_after_cents
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    Ok(done(
        format!("{} ledger entries", rows.len()),
        format!("Account {id}, newest first: {list}."),
        None,
    ))
}

/// What readiness and the Pro action call the Pro price.
const PRO_PRICE: &str = "Pro price (live product zpay_plan=pro)";

async fn readiness(state: &AppState) -> Response {
    let key = match state.config.stripe_api_key.as_deref() {
        Some(key) if crate::config::is_live_stripe_key(key) && state.stripe.is_some() => "live key set",
        Some(key) if !key.trim().is_empty() => "set, but NOT a live-mode key (live actions are off)",
        _ => "missing",
    };
    let set = |present: bool| if present { "set" } else { "missing" };
    let webhook = state.stripe.as_ref().is_some_and(|s| s.has_webhook_secret());
    // Products are looked up only with a live key: never in another account.
    let (pro_price, mapping) = if key == "live key set" {
        match state.live_plans().await {
            Ok(plans) => (plans.checkout_price("pro").is_ok(), plans.summary()),
            Err(error) => {
                tracing::error!(%error, "readiness could not look up the live plan products");
                (false, "could not be looked up in Stripe (see the service log)".to_owned())
            }
        }
    } else {
        (false, "not looked up without a live STRIPE_API_KEY".to_owned())
    };
    let missing = [
        (key != "live key set", "STRIPE_API_KEY"),
        (!webhook, "STRIPE_WEBHOOK_SECRET"),
        (!pro_price, PRO_PRICE),
        (state.config.frontend_url.is_none(), "FRONTEND_URL"),
    ]
    .iter()
    .filter(|(missing, _)| *missing)
    .map(|(_, name)| *name)
    .collect::<Vec<_>>();
    let status = if missing.is_empty() {
        "Live actions ready".to_owned()
    } else {
        format!("Not ready: {}", missing.join(", "))
    };
    done(
        status,
        format!(
            "STRIPE_API_KEY: {key}. STRIPE_WEBHOOK_SECRET: {}. {PRO_PRICE}: {}. FRONTEND_URL: {}. Live plan products: {mapping}. The separate Stripe test account is {} and is never used by live actions.",
            set(webhook),
            set(pro_price),
            set(state.config.frontend_url.is_some()),
            if state.stripe_test.is_some() { "configured" } else { "not configured" },
        ),
        None,
    )
}

/// The default price of the live Pro product, or the refusal naming why not.
async fn live_pro_price(state: &AppState) -> Result<String, Fail> {
    let plans = state.live_plans().await.map_err(|error| {
        tracing::error!(%error, "the live Pro action is off: plan products could not be looked up");
        fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "price_unavailable",
            "The Pro price could not be looked up in Stripe. The Pro action is off.",
        )
    })?;
    plans.checkout_price("pro").map(str::to_owned).map_err(|reason| {
        tracing::error!("the live Pro action is off: {reason}");
        fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "price_unavailable",
            format!("No {PRO_PRICE}: {reason}. The Pro action is off."),
        )
    })
}

/// The live Stripe client, refusing anything else. Payments must be able to
/// settle, so the live webhook secret is required too.
fn live_stripe(state: &AppState) -> Result<&StripeClient, Fail> {
    let Some(stripe) = state.stripe.as_deref().filter(|s| s.is_live()) else {
        tracing::error!("STRIPE_API_KEY is missing or not a live-mode key; live operator actions are off");
        return Err(fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "live_stripe_unavailable",
            "Live Stripe is not configured (STRIPE_API_KEY must be a live-mode key). The test account is never used for live actions.",
        ));
    };
    if !stripe.has_webhook_secret() {
        tracing::error!("STRIPE_WEBHOOK_SECRET is not set; live operator actions are off");
        return Err(fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "webhook_unavailable",
            "STRIPE_WEBHOOK_SECRET is not set, so a payment could not settle. Live actions are off.",
        ));
    }
    Ok(stripe)
}

fn return_base(state: &AppState) -> Result<&str, Fail> {
    state.config.return_base().ok_or_else(|| {
        fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "frontend_url_unavailable",
            "FRONTEND_URL is not configured, so Stripe has no return address. Live actions are off.",
        )
    })
}

fn stripe_failed(error: &crate::stripe::StripeError) -> Fail {
    tracing::error!(%error, "live Stripe refused an operator console action");
    fail(StatusCode::BAD_GATEWAY, "stripe_refused", format!("Stripe did not complete the request: {error}"))
}

/// The account's live Stripe customer: the linked one after checking it at
/// Stripe, or a new live customer saved to the account.
async fn ensure_customer(
    state: &AppState,
    stripe: &StripeClient,
    id: &UserId,
    account: Option<&Account>,
) -> Result<String, Fail> {
    let user = id.to_string();
    if let Some(customer) = account.and_then(|a| a.stripe_customer_id.as_deref()) {
        stripe.live_customer(customer, &user).await.map_err(|error| {
            tracing::error!(%error, "linked Stripe customer failed the live check");
            fail(
                StatusCode::CONFLICT,
                "customer_mismatch",
                "The account's linked Stripe customer is not a live customer of this account. Nothing was charged.",
            )
        })?;
        return Ok(customer.to_owned());
    }
    let customer = stripe
        .create_live_customer(&user)
        .await
        .map_err(|e| stripe_failed(&e))?;
    crate::handlers::subscriptions::save_stripe_customer(state.store.as_ref(), id, &customer)
        .map_err(store_unavailable)?;
    Ok(customer)
}

async fn checkout(state: &AppState, id: &UserId, subscription: bool) -> Result<Response, Fail> {
    let stripe = live_stripe(state)?;
    let base = return_base(state)?.to_owned();
    let account = load_account(state, id)?;
    if subscription && account.as_ref().is_some_and(|a| a.subscription.is_some()) {
        return Err(fail(
            StatusCode::CONFLICT,
            "already_subscribed",
            "This account already has a subscription. Use the Customer Portal to manage it.",
        ));
    }
    let price = if subscription {
        live_pro_price(state).await?
    } else {
        String::new()
    };
    if subscription {
        // Check the price before touching the customer, so a bad price changes nothing.
        stripe.live_pro_terms(&price).await.map_err(|e| stripe_failed(&e))?;
    }
    let customer = ensure_customer(state, stripe, id, account.as_ref()).await?;
    let user = id.to_string();
    let action = uuid::Uuid::new_v4().to_string();
    let success = format!("{base}/checkout/success?session_id={{CHECKOUT_SESSION_ID}}");
    let cancel = format!("{base}/checkout/cancelled");
    let url = stripe
        .live_checkout(&LiveCheckout {
            subscription,
            user: &user,
            customer: &customer,
            price: &price,
            success: &success,
            cancel: &cancel,
            action: &action,
        })
        .await
        .map_err(|e| stripe_failed(&e))?;
    tracing::info!(account = %id, action = %action, subscription, "live Checkout session created");
    let (status, terms) = if subscription {
        ("Live Pro Checkout opened", "Pro at USD 20.00 today, then USD 20.00 every month until cancelled")
    } else {
        ("Live credit Checkout opened", "a one-time USD 5.00 payment for 500 credit cents")
    };
    Ok(done(
        status,
        format!(
            "Live Stripe Checkout for {terms} on account {id} (action {action}). Nothing is charged until you confirm on Stripe; the signed Stripe webhook then updates the account. A hosted page is not proof of payment: run the readbacks afterwards."
        ),
        Some(url),
    ))
}

async fn portal(state: &AppState, id: &UserId) -> Result<Response, Fail> {
    let stripe = live_stripe(state)?;
    let return_url = super::checkout_pages::portal_return_url(return_base(state)?);
    let account = load_account(state, id)?;
    if account.as_ref().and_then(|a| a.stripe_customer_id.as_ref()).is_none() {
        return Err(fail(
            StatusCode::CONFLICT,
            "no_customer",
            "This account has no Stripe customer yet. Make a live purchase first.",
        ));
    }
    // Linked customer only (never created here), checked live at Stripe.
    let customer = ensure_customer(state, stripe, id, account.as_ref()).await?;
    let url = stripe
        .live_portal(&customer, &return_url)
        .await
        .map_err(|e| stripe_failed(&e))?;
    Ok(done(
        "Live Customer Portal opened",
        format!("Live Stripe Customer Portal for account {id}. Cancellations and card changes made there are real."),
        Some(url),
    ))
}
