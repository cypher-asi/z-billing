//! Subscription management handlers.

use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};

use z_billing_core::{Account, AccountPatch, UserId};
use z_billing_store::Store;

use crate::auth::AuthUser;
use crate::error::ApiError;
use crate::state::AppState;
use crate::stripe::plans::{CatalogError, PlanUnavailable};

// ============================================================================
// Types
// ============================================================================

/// Request to create a subscription checkout session.
#[derive(Debug, Deserialize)]
pub struct SubscriptionCheckoutRequest {
    /// The plan to subscribe to.
    pub plan: String,
}

/// Response with a checkout URL.
#[derive(Debug, Serialize)]
pub struct CheckoutResponse {
    /// The Stripe Checkout URL to redirect the user to.
    pub url: String,
}

/// Current subscription status.
#[derive(Debug, Serialize)]
pub struct SubscriptionStatusResponse {
    /// Current plan name.
    pub plan: String,
    /// Whether the user has an active paid subscription.
    pub is_subscribed: bool,
    /// Monthly credit allowance for the current plan.
    pub monthly_credits: i64,
    /// End of current billing period (next renewal date). Null for free tier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_period_end: Option<String>,
}

// ============================================================================
// Price resolution
// ============================================================================

/// The `FRONTEND_URL` return base, or 503 when it is missing (never a fallback).
pub(crate) fn return_base(state: &AppState) -> Result<&str, ApiError> {
    state
        .config
        .return_base()
        .ok_or_else(|| ApiError::Unavailable("Checkout is unavailable: FRONTEND_URL is not configured".into()))
}

/// The live Stripe price to sell `plan` with: the default price of the
/// plan's product, looked up in Stripe ([`crate::stripe::plans`]).
///
/// An unknown plan is a bad request. A plan whose product or price cannot be
/// found, or Stripe being unreachable, refuses with 503 and the reason.
async fn live_plan_price(state: &AppState, plan: &str) -> Result<String, ApiError> {
    let unknown = || {
        ApiError::BadRequest(format!("Invalid plan: '{plan}'. Must be pro, crusader, or sage."))
    };
    if !state.config.stripe_plans.iter().any(|p| p.key == plan && p.checkout) {
        return Err(unknown());
    }
    let plans = state.live_plans().await.map_err(|error| catalog_refused(plan, &error))?;
    plans
        .checkout_price(plan)
        .map(str::to_owned)
        .map_err(|reason| match reason {
            PlanUnavailable::NotOffered(_) => unknown(),
            reason => plan_refused(plan, &reason),
        })
}

/// A plan Stripe has no single priced product for. The reason names only
/// the plan's metadata and product ids, so callers see it.
fn plan_refused(plan: &str, reason: &PlanUnavailable) -> ApiError {
    tracing::error!(plan, "Checkout refused: {reason}");
    ApiError::Unavailable(format!("Checkout for plan '{plan}' is unavailable: {reason}"))
}

/// Stripe could not be asked. Its error text stays in the log.
fn catalog_refused(plan: &str, error: &CatalogError) -> ApiError {
    tracing::error!(plan, "Checkout refused: {error}");
    ApiError::Unavailable(format!(
        "Checkout for plan '{plan}' is unavailable: its Stripe price could not be looked up"
    ))
}

/// Resolve the operator plan against Stripe, not just local configuration.
pub(super) async fn operator_price(state: &AppState) -> Result<String, ApiError> {
    let id = live_plan_price(state, "pro").await?;
    let stripe = state.stripe.as_ref().ok_or_else(|| ApiError::Internal("Stripe not configured".into()))?;
    let price = stripe.get_price(&id).await
        .map_err(|e| ApiError::Internal(format!("Stripe price lookup failed: {e}")))?;
    validate_operator_price(&id, &price)?;
    Ok(id)
}

/// Resolve the separate test account's Pro price (the default price of its
/// product tagged `zpay_plan=pro`) against that account. Must be the same
/// test-mode $20 monthly price.
pub(super) async fn operator_test_price(state: &AppState) -> Result<String, ApiError> {
    let plans = state
        .test_account_plans()
        .await
        .map_err(|error| catalog_refused("pro", &error))?;
    let id = plans
        .checkout_price("pro")
        .map_err(|reason| plan_refused("pro", &reason))?
        .to_owned();
    let stripe = state
        .stripe_test
        .as_ref()
        .ok_or_else(|| ApiError::Internal("Stripe test mode not configured".into()))?;
    let price = stripe
        .get_price(&id)
        .await
        .map_err(|e| ApiError::Internal(format!("Stripe test price lookup failed: {e}")))?;
    validate_operator_price(&id, &price)?;
    Ok(id)
}

fn validate_operator_price(id: &str, price: &serde_json::Value) -> Result<(), ApiError> {
    let recurring = &price["recurring"];
    // Stripe may also express the amount as a decimal string in cents.
    let exact_amount = match price.get("unit_amount_decimal") {
        None => true,
        Some(value) => value.as_str().is_some_and(|s| {
            s == "2000" || s.strip_prefix("2000.").is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|b| b == b'0')
            })
        }),
    };
    if price["object"] == "price"
        && price["id"] == id
        && price["active"] == true
        && price["livemode"] == false
        && price["type"] == "recurring"
        && price["currency"] == "usd"
        && price["unit_amount"].as_i64() == Some(2000)
        && exact_amount
        && price["billing_scheme"] == "per_unit"
        && ["tiers", "tiers_mode", "custom_unit_amount", "transform_quantity"]
            .iter().all(|key| price[*key].is_null())
        && recurring["interval"] == "month"
        && recurring["interval_count"].as_i64() == Some(1)
        && recurring["usage_type"] == "licensed"
        && recurring["aggregate_usage"].is_null()
        && recurring["meter"].is_null()
    {
        Ok(())
    } else {
        Err(ApiError::Internal("Expected an active test-mode $20 monthly per-unit Pro price".into()))
    }
}

#[cfg(test)]
mod operator_price_tests {
    use super::validate_operator_price;
    use serde_json::{json, Value};

    const ID: &str = "price_operator";

    fn fixture() -> Value {
        json!({
            "id": ID, "object": "price", "livemode": false, "active": true,
            "type": "recurring", "currency": "usd", "billing_scheme": "per_unit",
            "unit_amount": 2000, "unit_amount_decimal": "2000.00",
            "tiers_mode": null, "custom_unit_amount": null, "transform_quantity": null,
            "recurring": {"interval": "month", "interval_count": 1,
                          "usage_type": "licensed", "aggregate_usage": null, "meter": null}
        })
    }

    #[test]
    fn accepts_test_pro_price() {
        assert!(validate_operator_price(ID, &fixture()).is_ok());
    }

    #[test]
    fn rejects_incompatible_prices() {
        for (path, value) in [
            ("/object", json!("product")), ("/id", json!("price_other")),
            ("/livemode", json!(true)), ("/active", json!(false)),
            ("/currency", json!("eur")), ("/type", json!("one_time")),
            ("/unit_amount", json!(1999)), ("/unit_amount_decimal", json!("2000.01")),
            ("/billing_scheme", json!("tiered")), ("/tiers_mode", json!("volume")),
            ("/tiers", json!([])), ("/custom_unit_amount", json!({"minimum": 2000})),
            ("/transform_quantity", json!({"divide_by": 10, "round": "up"})),
            ("/recurring/interval", json!("year")), ("/recurring/interval_count", json!(2)),
            ("/recurring/usage_type", json!("metered")), ("/recurring/meter", json!("mtr_test")),
            ("/recurring/aggregate_usage", json!("sum")),
        ] {
            let mut price = fixture();
            if path == "/tiers" {
                price["tiers"] = value;
            } else {
                *price.pointer_mut(path).unwrap() = value;
            }
            assert!(validate_operator_price(ID, &price).is_err(), "accepted {path}");
        }
        let mut price = fixture();
        price.as_object_mut().unwrap().remove("livemode");
        assert!(validate_operator_price(ID, &price).is_err());
    }
}

// ============================================================================
// Handlers
// ============================================================================

/// Create a Stripe Checkout session for subscribing to a tier.
///
/// Returns a checkout URL that the frontend should redirect the user to.
pub async fn checkout(
    State(state): State<Arc<AppState>>,
    auth: AuthUser,
    Json(body): Json<SubscriptionCheckoutRequest>,
) -> Result<Json<CheckoutResponse>, ApiError> {
    let price_id = live_plan_price(&state, &body.plan).await?;
    let base = return_base(&state)?;
    let success_url = format!("{base}/checkout/success");
    let cancel_url = format!("{base}/checkout/cancelled");
    checkout_for(&state, &auth, &body.plan, &price_id, &success_url, &cancel_url).await
}

pub(super) async fn checkout_for(
    state: &AppState,
    auth: &AuthUser,
    plan: &str,
    price_id: &str,
    success_url: &str,
    cancel_url: &str,
) -> Result<Json<CheckoutResponse>, ApiError> {
    let stripe = state.stripe.as_ref().ok_or_else(|| {
        ApiError::Internal("Stripe not configured".into())
    })?;

    // Check if user already has a Stripe customer ID
    let account = state.store.get_account(&auth.user_id)?;
    let customer_id = account.as_ref().and_then(|a| a.stripe_customer_id.as_deref());

    // Prevent duplicate subscriptions — if user has any subscription (active or
    // cancelling but not yet expired), they should use the Customer Portal instead.
    if let Some(ref acc) = account {
        if acc.subscription.is_some() {
            return Err(ApiError::BadRequest(
                "You already have a subscription. Use the Customer Portal to manage or change plans.".into(),
            ));
        }
    }

    let session = stripe
        .create_subscription_checkout(
            customer_id,
            &auth.user_id.to_string(),
            price_id,
            success_url,
            cancel_url,
        )
        .await
        .map_err(|e| ApiError::Internal(format!("Stripe checkout failed: {e}")))?;

    let url = session.url.ok_or_else(|| {
        ApiError::Internal("Stripe returned no checkout URL".into())
    })?;

    tracing::info!(
        user_id = %auth.user_id,
        plan = %plan,
        "Subscription checkout session created"
    );

    Ok(Json(CheckoutResponse { url }))
}

/// Create a Stripe Customer Portal session for managing an existing subscription.
///
/// Returns a portal URL for card updates, plan changes, and cancellation.
pub async fn portal(
    State(state): State<Arc<AppState>>,
    auth: AuthUser,
) -> Result<Json<CheckoutResponse>, ApiError> {
    let return_url = super::checkout_pages::portal_return_url(return_base(&state)?);
    portal_for(&state, &auth, &return_url).await
}

pub(super) async fn portal_for(
    state: &AppState,
    auth: &AuthUser,
    return_url: &str,
) -> Result<Json<CheckoutResponse>, ApiError> {
    let stripe = state.stripe.as_ref().ok_or_else(|| {
        ApiError::Internal("Stripe not configured".into())
    })?;

    let account = state
        .store
        .get_account(&auth.user_id)?
        .ok_or_else(|| ApiError::NotFound("Account not found".into()))?;

    let customer_id = account.stripe_customer_id.as_deref().ok_or_else(|| {
        ApiError::BadRequest("No Stripe customer found. Subscribe to a plan first.".into())
    })?;

    let portal = stripe
        .create_portal_session(customer_id, return_url)
        .await
        .map_err(|e| ApiError::Internal(format!("Stripe portal failed: {e}")))?;

    let url = portal
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::Internal("Stripe returned no portal URL".into()))?
        .to_string();

    Ok(Json(CheckoutResponse { url }))
}

/// Get the current subscription status.
pub async fn status(
    State(state): State<Arc<AppState>>,
    auth: AuthUser,
) -> Result<Json<SubscriptionStatusResponse>, ApiError> {
    let account = state
        .store
        .get_account(&auth.user_id)?
        .ok_or_else(|| ApiError::NotFound("Account not found".into()))?;

    let plan = account.current_plan();
    let is_subscribed = account.subscription.is_some()
        && account
            .subscription
            .as_ref()
            .map_or(false, |s| s.status == z_billing_core::SubscriptionStatus::Active);

    let period_end = account
        .subscription
        .as_ref()
        .map(|s| s.current_period_end.to_rfc3339());

    Ok(Json(SubscriptionStatusResponse {
        plan: format!("{:?}", plan).to_lowercase(),
        is_subscribed,
        monthly_credits: plan.monthly_credits(),
        current_period_end: period_end,
    }))
}

// ============================================================================
// zOS-compatible subscription endpoints
//
// These endpoints match the API contract expected by the zos frontend
// billing module (/api/subscriptions/zero-pro, /status, /cancel).
// ============================================================================

/// Request body for zos Zero Pro subscription.
#[derive(Debug, Deserialize)]
pub struct ZosSubscribeRequest {
    #[serde(rename = "billingDetails")]
    pub billing_details: ZosBillingDetails,
    #[serde(rename = "paymentMethodId")]
    pub payment_method_id: String,
}

#[derive(Debug, Deserialize)]
pub struct ZosBillingDetails {
    pub email: Option<String>,
    pub name: Option<String>,
    pub address: Option<serde_json::Value>,
}

/// Response for zos subscribe.
#[derive(Debug, Serialize)]
pub struct ZosSubscribeResponse {
    #[serde(rename = "subscriptionId")]
    pub subscription_id: String,
    #[serde(rename = "clientSecret")]
    pub client_secret: Option<String>,
    pub status: String,
}

/// Response for zos status.
#[derive(Debug, Serialize)]
pub struct ZosStatusResponse {
    pub subscription: Option<ZosSubscriptionInfo>,
}

#[derive(Debug, Serialize)]
pub struct ZosSubscriptionInfo {
    pub status: String,
    #[serde(rename = "type")]
    pub sub_type: String,
    #[serde(rename = "stripeSubscriptionId")]
    pub stripe_subscription_id: String,
    #[serde(rename = "currentPeriodEnd")]
    pub current_period_end: Option<String>,
}

/// Response for zos cancel.
#[derive(Debug, Serialize)]
pub struct ZosCancelResponse {
    pub cancelled: bool,
}

/// Record the user's Stripe customer ID, creating the account if needed.
///
/// Writes only `stripe_customer_id` (and `updated_at`), never the balance or
/// lifetime totals, so a grant, usage charge or refill that landed while the
/// caller waited on Stripe is kept.
///
/// # Errors
/// Returns an error if the store fails.
pub fn save_stripe_customer(
    store: &dyn Store,
    user_id: &UserId,
    customer_id: &str,
) -> Result<Account, ApiError> {
    store.create_account(&Account::new(*user_id))?;
    let patch = AccountPatch {
        stripe_customer_id: Some(customer_id.to_string()),
        ..AccountPatch::default()
    };
    Ok(store.update_account(user_id, &patch)?)
}

/// Create a Zero Pro subscription (zos-compatible inline card flow).
///
/// Accepts a payment method ID from the frontend Stripe Elements card form,
/// creates or retrieves a Stripe customer, creates a subscription on the
/// Pro tier, and returns a client secret for payment confirmation.
pub async fn subscribe_zero_pro(
    State(state): State<Arc<AppState>>,
    auth: AuthUser,
    Json(body): Json<ZosSubscribeRequest>,
) -> Result<Json<ZosSubscribeResponse>, ApiError> {
    let stripe = state.stripe.as_ref().ok_or_else(|| {
        ApiError::Internal("Stripe not configured".into())
    })?;

    // Check for existing subscription
    let account = state.store.get_account(&auth.user_id)?;
    if let Some(ref acc) = account {
        if acc.subscription.is_some() {
            return Err(ApiError::BadRequest(
                "You already have a subscription.".into(),
            ));
        }
    }

    // Get the Pro price (standard $20 for new signups)
    let price_id = live_plan_price(&state, "pro").await?;

    // Get or create Stripe customer
    let customer_id = if let Some(cid) = account.as_ref().and_then(|a| a.stripe_customer_id.as_deref()) {
        cid.to_string()
    } else {
        let customer = stripe
            .create_customer(
                &auth.user_id.to_string(),
                body.billing_details.email.as_deref(),
                body.billing_details.name.as_deref(),
            )
            .await
            .map_err(|e| ApiError::Internal(format!("Failed to create customer: {e}")))?;

        // Save customer ID. The account read above is stale by now (the
        // Stripe call took a while), so write only the customer ID.
        save_stripe_customer(state.store.as_ref(), &auth.user_id, &customer.id)?;

        customer.id
    };

    // Attach payment method and set as default
    stripe
        .attach_payment_method(&body.payment_method_id, &customer_id)
        .await
        .map_err(|e| ApiError::Internal(format!("Failed to attach payment method: {e}")))?;

    // Create subscription with expanded payment intent
    let sub = stripe
        .create_inline_subscription(
            &customer_id,
            &price_id,
            &body.payment_method_id,
            &auth.user_id.to_string(),
        )
        .await
        .map_err(|e| ApiError::Internal(format!("Failed to create subscription: {e}")))?;

    let subscription_id = sub.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let status = sub.get("status").and_then(|v| v.as_str()).unwrap_or("incomplete").to_string();

    // Extract client_secret from expanded latest_invoice.payment_intent
    let client_secret = sub
        .get("latest_invoice")
        .and_then(|inv| inv.get("payment_intent"))
        .and_then(|pi| pi.get("client_secret"))
        .and_then(|cs| cs.as_str())
        .map(|s| s.to_string());

    tracing::info!(
        user_id = %auth.user_id,
        subscription_id = %subscription_id,
        "zOS Zero Pro subscription created"
    );

    Ok(Json(ZosSubscribeResponse {
        subscription_id,
        client_secret,
        status,
    }))
}

/// Get subscription status (zos-compatible response shape).
pub async fn status_zero_pro(
    State(state): State<Arc<AppState>>,
    auth: AuthUser,
) -> Result<Json<ZosStatusResponse>, ApiError> {
    let account = state.store.get_account(&auth.user_id)?;

    let subscription = account
        .and_then(|acc| {
            acc.subscription.map(|sub| {
                let status = match sub.status {
                    z_billing_core::SubscriptionStatus::Active => "active",
                    z_billing_core::SubscriptionStatus::Cancelled => "cancelled",
                    z_billing_core::SubscriptionStatus::PastDue => "past_due",
                };

                ZosSubscriptionInfo {
                    status: status.to_string(),
                    sub_type: "ZERO".to_string(),
                    stripe_subscription_id: sub.stripe_subscription_id.unwrap_or_default(),
                    current_period_end: Some(sub.current_period_end.to_rfc3339()),
                }
            })
        });

    Ok(Json(ZosStatusResponse { subscription }))
}

/// Cancel subscription at end of billing period (zos-compatible).
pub async fn cancel_zero_pro(
    State(state): State<Arc<AppState>>,
    auth: AuthUser,
) -> Result<Json<ZosCancelResponse>, ApiError> {
    let account = state
        .store
        .get_account(&auth.user_id)?
        .ok_or_else(|| ApiError::NotFound("Account not found".into()))?;

    let sub = account
        .subscription
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("No active subscription".into()))?;

    let sub_id = sub
        .stripe_subscription_id
        .as_deref()
        .ok_or_else(|| ApiError::BadRequest("No Stripe subscription ID".into()))?;

    let stripe = state.stripe.as_ref().ok_or_else(|| {
        ApiError::Internal("Stripe not configured".into())
    })?;

    stripe
        .cancel_subscription_at_period_end(sub_id)
        .await
        .map_err(|e| ApiError::Internal(format!("Failed to cancel: {e}")))?;

    tracing::info!(
        user_id = %auth.user_id,
        subscription_id = %sub_id,
        "zOS subscription cancelled at period end"
    );

    Ok(Json(ZosCancelResponse { cancelled: true }))
}
