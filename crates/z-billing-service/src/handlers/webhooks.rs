//! Webhook handlers for Stripe and Lago.

use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use serde::{Deserialize, Serialize};

use super::webhook_ledger::{Ledger, Notice};
use z_billing_core::{AccountPatch, CreditTransaction, Plan, Subscription, SubscriptionStatus};

use crate::crypto::{constant_time_eq, hmac_sha256_hex};
use crate::error::ApiError;
use crate::state::AppState;
use crate::stripe::plans::{PlanMap, PriceRef};

/// Stripe webhook payload (simplified).
#[derive(Debug, Deserialize)]
pub struct StripeWebhook {
    /// Event type.
    #[serde(rename = "type")]
    pub event_type: String,
    /// Event ID.
    pub id: String,
    /// Event data.
    pub data: StripeEventData,
}

/// Stripe event data container.
#[derive(Debug, Deserialize)]
pub struct StripeEventData {
    /// Event object.
    pub object: serde_json::Value,
}

/// Webhook response.
#[derive(Debug, Serialize)]
pub struct WebhookResponse {
    /// Whether the webhook was processed.
    pub received: bool,
}

/// Handle Stripe webhooks.
pub async fn stripe_webhook(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: String,
) -> Result<Json<WebhookResponse>, ApiError> {
    // Get signature header (required even if we skip verification)
    let signature = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or(ApiError::StripeWebhookSignature("Missing signature"))?;

    // Verify signature -- reject if webhook secret or client is not configured
    let stripe = state.stripe.as_ref().ok_or_else(|| {
        tracing::error!("Stripe webhook received but Stripe client not configured");
        ApiError::Internal("Webhook processing unavailable".into())
    })?;

    if state.config.stripe_webhook_secret.is_none() {
        tracing::error!("Stripe webhook received but STRIPE_WEBHOOK_SECRET not configured");
        return Err(ApiError::Internal("Webhook processing unavailable".into()));
    }

    stripe
        .verify_webhook_signature(&body, signature)
        .map_err(|e| {
            tracing::warn!(error = %e, "Invalid Stripe webhook signature");
            ApiError::StripeWebhookSignature("Webhook Error: Invalid webhook signature")
        })?;

    // Parse webhook payload
    let webhook: StripeWebhook =
        serde_json::from_str(&body).map_err(|e| ApiError::BadRequest(e.to_string()))?;

    tracing::info!(
        event_type = %webhook.event_type,
        event_id = %webhook.id,
        "Received Stripe webhook"
    );

    if webhook.event_type == "checkout.session.completed"
        && webhook
            .data
            .object
            .pointer("/metadata/type")
            .and_then(|v| v.as_str())
            == Some("credits")
    {
        // This ledger claims the settlement atomically by
        // session and payment intent. Two different event IDs still produce one grant.
        crate::compat::credits::complete_checkout(&state, &webhook.data.object, None)
            .await
            .map_err(|error| {
                ApiError::Internal(format!("Credit checkout not settled: {error:?}"))
            })?;
        return Ok(Json(WebhookResponse { received: true }));
    }

    if crate::compat::stripe_events::dispatch(&state, &webhook)
        .await
        .map_err(|error| {
            ApiError::Internal(format!("Payments event processing failed: {error:?}"))
        })?
    {
        return Ok(Json(WebhookResponse { received: true }));
    }

    // Plans are looked up before the event is claimed: when Stripe cannot be
    // asked, the event is refused unclaimed and Stripe delivers it again.
    let plans = if needs_plans(&webhook) {
        Some(state.live_plans().await.map_err(|error| {
            tracing::error!(event_id = %webhook.id, %error, "Stripe webhook deferred: plan products could not be looked up");
            ApiError::Unavailable("Plan products could not be looked up; deliver again later".into())
        })?)
    } else {
        None
    };

    // Replay protection: reject if this event was already processed
    let Some(mut ledger) = Ledger::begin(state.store.as_ref(), &webhook.id).await? else {
        tracing::warn!(event_id = %webhook.id, "Duplicate Stripe webhook event, skipping");
        return Ok(Json(WebhookResponse { received: true }));
    };
    let mut notices = Vec::new();

    // Handle different event types
    let event_type = webhook.event_type.as_str();
    match event_type {
        "checkout.session.completed" => {
            handle_checkout_completed(&mut ledger, &mut notices, &webhook.data.object).await?;
        }
        "payment_intent.succeeded" => {
            handle_payment_succeeded(&webhook.data.object).await?;
        }
        "customer.subscription.created" | "customer.subscription.updated" => {
            handle_subscription_update(&mut ledger, &mut notices, plans.as_deref(), &webhook.data.object, event_type)
                .await?;
        }
        "customer.subscription.deleted" => {
            handle_subscription_deleted(&mut ledger, &mut notices, &webhook.data.object).await?;
        }
        "invoice.paid" => {
            handle_invoice_paid(&mut ledger, &mut notices, plans.as_deref(), &webhook.data.object).await?;
        }
        "invoice.payment_failed" => {
            handle_payment_failed(&mut ledger, &mut notices, &webhook.data.object).await?;
        }
        _ => {
            tracing::debug!(event_type = %webhook.event_type, "Unhandled Stripe event");
        }
    }

    ledger.commit().await?;
    for notice in notices {
        notice.publish(&state);
    }

    Ok(Json(WebhookResponse { received: true }))
}

/// Whether the event's plan has to be read from its Stripe product: a
/// subscription created or updated, or a subscription invoice paid.
fn needs_plans(webhook: &StripeWebhook) -> bool {
    match webhook.event_type.as_str() {
        "customer.subscription.created" | "customer.subscription.updated" => true,
        "invoice.paid" => webhook.data.object.get("subscription").is_some_and(serde_json::Value::is_string),
        _ => false,
    }
}

/// Lago webhook payload.
#[derive(Debug, Deserialize)]
pub struct LagoWebhook {
    /// Webhook type.
    pub webhook_type: String,
    /// Object type.
    pub object_type: String,
    /// Event data.
    #[serde(flatten)]
    pub data: serde_json::Value,
}

/// Handle Lago webhooks.
pub async fn lago_webhook(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: String,
) -> Result<Json<WebhookResponse>, ApiError> {
    // Verify webhook signature -- reject if secret is not configured
    let webhook_secret = state.config.lago_webhook_secret.as_ref().ok_or_else(|| {
        tracing::error!("Lago webhook received but LAGO_WEBHOOK_SECRET not configured");
        ApiError::Internal("Webhook processing unavailable".into())
    })?;

    let signature = headers
        .get("x-lago-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::BadRequest("Missing Lago signature".into()))?;

    verify_lago_signature(&body, signature, webhook_secret).map_err(|e| {
        tracing::warn!(error = %e, "Invalid Lago webhook signature");
        ApiError::BadRequest("Invalid webhook signature".into())
    })?;

    // Parse webhook payload
    let webhook: LagoWebhook =
        serde_json::from_str(&body).map_err(|e| ApiError::BadRequest(e.to_string()))?;

    tracing::info!(
        webhook_type = %webhook.webhook_type,
        object_type = %webhook.object_type,
        "Received Lago webhook"
    );

    // Build dedup key from webhook_type + inner lago_id (Lago has no top-level event ID)
    let lago_id = webhook
        .data
        .get(&webhook.object_type)
        .or_else(|| webhook.data.get("subscription"))
        .or_else(|| webhook.data.get("invoice"))
        .and_then(|obj| obj.get("lago_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let dedup_key = format!("lago:{}:{}", webhook.webhook_type, lago_id);

    // Replay protection: reject if this event was already processed
    if state.store.has_webhook_event(&dedup_key)? {
        tracing::warn!(dedup_key = %dedup_key, "Duplicate Lago webhook event, skipping");
        return Ok(Json(WebhookResponse { received: true }));
    }

    // Handle different webhook types
    match webhook.webhook_type.as_str() {
        "subscription.started" => {
            handle_lago_subscription_started(&state, &webhook.data).await?;
        }
        "subscription.terminated" => {
            handle_lago_subscription_terminated(&state, &webhook.data).await?;
        }
        "invoice.created" => {
            handle_lago_invoice_created(&state, &webhook.data).await?;
        }
        "subscription.usage_threshold_reached" => {
            handle_lago_usage_threshold(&state, &webhook.data).await?;
        }
        _ => {
            tracing::debug!(webhook_type = %webhook.webhook_type, "Unhandled Lago event");
        }
    }

    // Record event as processed for replay protection
    state.store.record_webhook_event(&dedup_key, "lago")?;

    Ok(Json(WebhookResponse { received: true }))
}

// Stripe webhook handlers

#[allow(clippy::cast_precision_loss)]
async fn handle_checkout_completed(
    ledger: &mut Ledger<'_>,
    notices: &mut Vec<Notice>,
    data: &serde_json::Value,
) -> Result<(), ApiError> {
    let mode = data
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("payment");

    // Subscription checkouts are handled via customer.subscription.created webhook
    // which fires after checkout. Here we just save the stripe_customer_id.
    if mode == "subscription" {
        let user_id_str = data.get("client_reference_id").and_then(|v| v.as_str());
        let customer_id = data.get("customer").and_then(|v| v.as_str());

        if let (Some(uid_str), Some(cid)) = (user_id_str, customer_id) {
            if let Ok(user_id) = uid_str.parse::<z_billing_core::UserId>() {
                ledger.get_or_create_account(&user_id).await?;
                let patch = AccountPatch {
                    stripe_customer_id: Some(cid.to_string()),
                    ..AccountPatch::default()
                };
                ledger.update_account(&user_id, &patch).await?;

                tracing::info!(
                    user_id = %uid_str,
                    customer_id = %cid,
                    "Subscription checkout completed — customer ID saved"
                );
            }
        }
        return Ok(());
    }

    // Credit purchase checkout (mode=payment)
    // Extract relevant fields
    let user_id_str = data
        .get("client_reference_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::BadRequest("Missing client_reference_id".into()))?;

    let session_id = data.get("id").and_then(|v| v.as_str());

    let payment_status = data
        .get("payment_status")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    // Only process if payment is complete
    if payment_status != "paid" {
        tracing::info!(
            session_id = ?session_id,
            payment_status = %payment_status,
            "Checkout session not paid yet, skipping"
        );
        return Ok(());
    }

    // Get credits amount from metadata
    let credits_amount = data
        .get("metadata")
        .and_then(|m| m.get("credits_amount"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<i64>().ok())
        .or_else(|| {
            // Fall back to amount_total if metadata not present
            data.get("amount_total").and_then(serde_json::Value::as_i64)
        })
        .unwrap_or(0);

    let amount_total = data
        .get("amount_total")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);

    let session_id = session_id
        .filter(|s| {
            s.strip_prefix("cs_").is_some_and(|id| {
                !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
        })
        .ok_or_else(|| ApiError::BadRequest("Missing or invalid checkout session ID".into()))?;
    if credits_amount <= 0 || amount_total <= 0 {
        return Err(ApiError::BadRequest(
            "Checkout amounts must be positive".into(),
        ));
    }

    let payment_intent = data
        .get("payment_intent")
        .and_then(|v| v.as_str())
        .map(String::from);

    tracing::info!(
        user_id = %user_id_str,
        session_id = %session_id,
        credits_amount = %credits_amount,
        amount_total = %amount_total,
        payment_intent = ?payment_intent,
        "Processing checkout completion"
    );

    // Parse user_id
    let user_id: z_billing_core::UserId = user_id_str
        .parse()
        .map_err(|_| ApiError::BadRequest(format!("Invalid user_id: {user_id_str}")))?;

    let purchase = CreditTransaction::purchase(
        user_id,
        credits_amount,
        0,
        format!(
            "Purchased ${:.2} credits via Stripe (session: {session_id})",
            amount_total as f64 / 100.0
        ),
    );
    let Some(tx) = ledger.settle_checkout(session_id, purchase).await? else {
        return Ok(());
    };
    let balance = tx.balance_after_cents;

    // Broadcast balance update to WebSocket clients
    #[allow(clippy::cast_precision_loss)]
    notices.push(Notice::Balance(
        serde_json::json!({
            "type": "balance.updated",
            "userId": user_id_str,
            "balanceCents": balance,
            "balanceFormatted": format!("${:.2}", balance as f64 / 100.0),
        })
        .to_string(),
    ));

    tracing::info!(
        user_id = %user_id_str,
        credits_added = %credits_amount,
        new_balance = %balance,
        transaction_id = %tx.id,
        "Credits added from Stripe checkout"
    );

    notices.push(Notice::Track(
        "payment_completed",
        user_id_str.to_owned(),
        serde_json::json!({
            "amount_cents": amount_total,
            "amount_dollars": amount_total as f64 / 100.0,
            "credits_purchased": credits_amount,
            "balance_after": balance,
        }),
    ));

    Ok(())
}

async fn handle_payment_succeeded(data: &serde_json::Value) -> Result<(), ApiError> {
    let payment_intent_id = data.get("id").and_then(|v| v.as_str()).unwrap_or("unknown");

    tracing::info!(
        payment_intent_id = %payment_intent_id,
        "Payment succeeded"
    );

    Ok(())
}

/// Resolve the active plan for an invoice from its line items, using the
/// supplied resolver to map a line's product and price to a `Plan`.
///
/// Picks the line item with the largest positive `amount`. For proration
/// invoices Stripe emits two lines — a positive line for the new period and
/// a negative line for the unused old period — so the largest positive
/// `amount` is the new tier being charged for.
///
/// Reading from the invoice (rather than `account.subscription`) avoids any
/// dependency on `customer.subscription.updated` having been persisted before
/// `invoice.paid` arrives.
fn plan_from_invoice_lines_with_resolver<F>(data: &serde_json::Value, resolver: F) -> Option<Plan>
where
    F: Fn(PriceRef<'_>) -> Option<Plan>,
{
    let (_, item) = plan_line(data)?;
    resolver(item)
}

/// The invoice line that pays for the plan, with its product and price: the
/// line with the largest positive `amount` (see
/// [`plan_from_invoice_lines_with_resolver`]).
fn plan_line(data: &serde_json::Value) -> Option<(&serde_json::Value, PriceRef<'_>)> {
    let lines = data
        .get("lines")
        .and_then(|l| l.get("data"))
        .and_then(|d| d.as_array())?;

    lines
        .iter()
        .filter_map(|line| {
            let amount = line.get("amount").and_then(serde_json::Value::as_i64)?;
            let item = PriceRef::from_item(line);
            (!item.is_empty()).then_some((amount, line, item))
        })
        .filter(|(amount, _, _)| *amount > 0)
        .max_by_key(|(amount, _, _)| *amount)
        .map(|(_, line, item)| (line, item))
}

/// Start of the billing period a subscription invoice pays for.
///
/// Uses the plan line's `period.start`. Falls back to the invoice's
/// `period_end`: for `subscription_cycle` invoices Stripe's invoice period is
/// the previous period, which ends where the new one starts, and for
/// `subscription_create` invoices it is the creation instant.
fn invoice_period_start(data: &serde_json::Value) -> Option<chrono::DateTime<chrono::Utc>> {
    plan_line(data)
        .and_then(|(line, _)| line.pointer("/period/start"))
        .or_else(|| data.get("period_end"))
        .and_then(serde_json::Value::as_i64)
        .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
}

/// Credits a full (create or renewal) invoice grants: the plan allowance less
/// what its period has already received, never negative.
fn renewal_credits(plan_credits: i64, already_granted: i64) -> i64 {
    (plan_credits - already_granted).max(0)
}

/// Resolve the active plan for an invoice from the plans' Stripe products.
/// `None` when no plan has a product.
fn plan_from_invoice_lines(plans: Option<&PlanMap>, data: &serde_json::Value) -> Option<Plan> {
    let plans = plans?;
    plan_from_invoice_lines_with_resolver(data, |item| plans.plan_for(item))
}

/// Extract user ID from a Stripe subscription or invoice object.
///
/// Tries metadata first, then falls back to looking up the account
/// by the Stripe customer ID (saved during checkout.session.completed).
async fn extract_user_id(
    data: &serde_json::Value,
    ledger: &mut Ledger<'_>,
) -> Result<Option<z_billing_core::UserId>, ApiError> {
    // Try metadata.user_id on the object itself
    let uid_str = data
        .get("metadata")
        .and_then(|m| m.get("user_id"))
        .and_then(|v| v.as_str())
        // Try subscription_details.metadata (for invoices)
        .or_else(|| {
            data.get("subscription_details")
                .and_then(|d| d.get("metadata"))
                .and_then(|m| m.get("user_id"))
                .and_then(|v| v.as_str())
        });

    if let Some(uid) = uid_str.and_then(|s| s.parse().ok()) {
        return Ok(Some(uid));
    }

    // Fallback: look up account by Stripe customer ID
    let Some(customer_id) = data.get("customer").and_then(|v| v.as_str()) else {
        return Ok(None);
    };
    Ok(ledger
        .find_account_by_stripe_customer(customer_id)
        .await?
        .map(|account| account.user_id))
}

/// Handle Stripe subscription created or updated.
///
/// Updates the zpay Account to mirror Stripe subscription state.
/// Handles new subscriptions, plan changes, cancellation pending, and status changes.
async fn handle_subscription_update(
    ledger: &mut Ledger<'_>,
    notices: &mut Vec<Notice>,
    plans: Option<&PlanMap>,
    data: &serde_json::Value,
    event_type: &str,
) -> Result<(), ApiError> {
    let subscription_id = data.get("id").and_then(|v| v.as_str()).unwrap_or("unknown");
    let status = data
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let cancel_at_period_end = data
        .get("cancel_at_period_end")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let user_id = match extract_user_id(data, ledger).await? {
        Some(uid) => uid,
        None => {
            tracing::warn!(subscription_id = %subscription_id, "Subscription update — no user_id in metadata or customer lookup, skipping");
            return Ok(());
        }
    };

    // Resolve the plan from the item's Stripe product.
    let no_item = serde_json::Value::Null;
    let item = data.pointer("/items/data/0").unwrap_or(&no_item);
    let Some(plan) = plans.and_then(|plans| plans.plan_for(PriceRef::from_item(item))) else {
        // With no plan product known every plan would read as Mortal and
        // downgrade paying subscribers; leave the account as it is.
        tracing::error!(
            subscription_id = %subscription_id,
            "No zpay plan has a Stripe product; subscription update left unapplied"
        );
        return Ok(());
    };

    // Parse billing period
    let period_start = data
        .get("current_period_start")
        .and_then(|v| v.as_i64())
        .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
        .unwrap_or_else(chrono::Utc::now);
    let period_end = data
        .get("current_period_end")
        .and_then(|v| v.as_i64())
        .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
        .unwrap_or_else(chrono::Utc::now);

    // Map Stripe status
    let sub_status = if cancel_at_period_end {
        SubscriptionStatus::Cancelled
    } else {
        match status {
            "active" | "trialing" => SubscriptionStatus::Active,
            "past_due" => SubscriptionStatus::PastDue,
            _ => SubscriptionStatus::Cancelled,
        }
    };

    // Update account
    let existing = ledger.get_or_create_account(&user_id).await?;
    let patch = AccountPatch {
        stripe_customer_id: data
            .get("customer")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        subscription: Some(Some(Subscription {
            plan: plan.clone(),
            status: sub_status,
            current_period_start: period_start,
            current_period_end: period_end,
            lago_subscription_id: String::new(),
            stripe_subscription_id: Some(subscription_id.to_string()),
            created_at: existing
                .subscription
                .as_ref()
                .map_or_else(chrono::Utc::now, |s| s.created_at),
        })),
        ..AccountPatch::default()
    };
    let account = ledger.update_account(&user_id, &patch).await?;

    // Grant referral credits on first subscription if this user was referred.
    // Only fires once — checked via ReferralBonus transaction history.
    if let Some(ref inviter_id_str) = account.referred_by {
        if let Ok(inviter_id) = inviter_id_str.parse::<z_billing_core::UserId>() {
            // Check if referral already granted
            let already_granted = ledger.has_referral_bonus(&user_id).await?;

            if !already_granted {
                let amount = super::credits::referral_grant_amount();

                // Grant to invitee
                let invitee_balance = {
                    let acc = ledger
                        .get_account(&user_id)
                        .await?
                        .unwrap_or(account.clone());
                    let nb = acc.balance_cents + amount;
                    let tx = CreditTransaction::referral_bonus(
                        user_id,
                        amount,
                        nb,
                        format!("Referral bonus — invited by {inviter_id_str}"),
                    );
                    ledger.add_credits(&user_id, amount, &tx).await?
                };

                // Grant to inviter
                let inviter_balance = {
                    let acc = ledger.get_or_create_account(&inviter_id).await?;
                    let nb = acc.balance_cents + amount;
                    let tx = CreditTransaction::referral_bonus(
                        inviter_id,
                        amount,
                        nb,
                        format!("Referral bonus — {} subscribed", user_id),
                    );
                    ledger.add_credits(&inviter_id, amount, &tx).await?
                };

                tracing::info!(
                    user_id = %user_id,
                    inviter_id = %inviter_id_str,
                    amount = %amount,
                    "Referral credits granted on first subscription"
                );

                // Broadcast balance updates
                #[allow(clippy::cast_precision_loss)]
                notices.push(Notice::Balance(
                    serde_json::json!({
                        "type": "balance.updated",
                        "userId": user_id.to_string(),
                        "balanceCents": invitee_balance,
                    })
                    .to_string(),
                ));
                notices.push(Notice::Balance(
                    serde_json::json!({
                        "type": "balance.updated",
                        "userId": inviter_id_str,
                        "balanceCents": inviter_balance,
                    })
                    .to_string(),
                ));
            }
        }
    }

    tracing::info!(
        user_id = %user_id,
        subscription_id = %subscription_id,
        plan = ?plan,
        status = %status,
        cancel_at_period_end = %cancel_at_period_end,
        "Subscription synced to zpay"
    );

    if event_type == "customer.subscription.created" {
        notices.push(Notice::Track(
            "subscription_created",
            user_id.to_string(),
            serde_json::json!({
                "plan": format!("{plan:?}"),
                "subscription_id": subscription_id,
            }),
        ));
    }

    // Sync pro status to zos-api (any paid tier = pro).
    // cancel_at_period_end means user still has access until period ends,
    // so they remain pro. Only handle_subscription_deleted revokes pro.
    let is_pro = plan != Plan::Mortal;
    notices.push(Notice::Pro(user_id, is_pro));

    Ok(())
}

/// Handle Stripe subscription deleted (fully ended).
///
/// Reverts the account to Mortal tier.
async fn handle_subscription_deleted(
    ledger: &mut Ledger<'_>,
    notices: &mut Vec<Notice>,
    data: &serde_json::Value,
) -> Result<(), ApiError> {
    let subscription_id = data.get("id").and_then(|v| v.as_str()).unwrap_or("unknown");

    let user_id = match extract_user_id(data, ledger).await? {
        Some(uid) => uid,
        None => {
            tracing::warn!(subscription_id = %subscription_id, "Subscription deleted — no user_id, skipping");
            return Ok(());
        }
    };

    if ledger.get_account(&user_id).await?.is_some() {
        let patch = AccountPatch {
            subscription: Some(None),
            ..AccountPatch::default()
        };
        ledger.update_account(&user_id, &patch).await?;

        tracing::info!(user_id = %user_id, subscription_id = %subscription_id, "Subscription ended — reverted to Mortal");

        notices.push(Notice::Track(
            "subscription_cancelled",
            user_id.to_string(),
            serde_json::json!({}),
        ));

        // Sync pro status to zos-api (no subscription = not pro)
        notices.push(Notice::Pro(user_id, false));
    }

    Ok(())
}

/// Compute the credit grant for a mid-cycle plan change, prorated by the
/// fraction of the billing cycle remaining.
///
/// Mirrors Stripe's money-side proration: when a subscription is updated mid-cycle
/// Stripe charges only the price *differential* for the remaining time. We grant
/// credits the same way — `(new_plan_credits - already_granted_this_cycle)` ×
/// the fraction of the cycle remaining — so credits issued track money charged.
///
/// `already_granted` is the sum of `monthly_allowance` transactions already
/// issued in the current billing period. Passing 0 yields the full new-tier
/// allowance prorated, which is only correct when no prior allowance has been
/// granted this cycle (e.g. fresh subscription created mid-cycle, if that ever
/// happens — current flow grants full month for create/cycle billing reasons).
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn prorated_upgrade_credits(
    plan_credits: i64,
    already_granted: i64,
    cycle_seconds: i64,
    remaining_seconds: i64,
) -> i64 {
    if cycle_seconds <= 0 {
        return 0;
    }
    let diff = (plan_credits - already_granted).max(0);
    if diff == 0 {
        return 0;
    }
    let remaining = remaining_seconds.max(0);
    let ratio = (remaining as f64 / cycle_seconds as f64).clamp(0.0, 1.0);
    (diff as f64 * ratio).round() as i64
}

/// Handle invoice.paid — grant monthly credits on subscription renewal.
#[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
async fn handle_invoice_paid(
    ledger: &mut Ledger<'_>,
    notices: &mut Vec<Notice>,
    plans: Option<&PlanMap>,
    data: &serde_json::Value,
) -> Result<(), ApiError> {
    // Only process subscription invoices
    let subscription_id = match data.get("subscription").and_then(|v| v.as_str()) {
        Some(id) => id,
        None => return Ok(()),
    };

    let user_id = match extract_user_id(data, ledger).await? {
        Some(uid) => uid,
        None => {
            tracing::warn!(subscription_id = %subscription_id, "invoice.paid — no user_id, skipping credit grant");
            return Ok(());
        }
    };

    let account = match ledger.get_account(&user_id).await? {
        Some(a) => a,
        None => {
            tracing::warn!(user_id = %user_id, "invoice.paid — account not found");
            return Ok(());
        }
    };

    // Resolve the active plan from the invoice's line items. Reading from the
    // invoice (rather than account.subscription) keeps this handler correct
    // even if customer.subscription.updated has not yet been persisted for the
    // same billing event.
    let Some(plan) = plan_from_invoice_lines(plans, data) else {
        tracing::warn!(
            user_id = %user_id,
            subscription_id = %subscription_id,
            "invoice.paid — no resolvable plan from invoice line items, skipping",
        );
        return Ok(());
    };
    let plan_credits = plan.monthly_credits();
    if plan_credits <= 0 {
        return Ok(());
    }

    let billing_reason = data
        .get("billing_reason")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let invoice_amount_cents = data
        .get("amount_paid")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);

    // Determine credits to grant based on the kind of billing event.
    // - subscription_update (mid-cycle plan change): grant proportional to
    //   the fraction of the cycle remaining, mirroring Stripe's money proration.
    // - subscription_create / subscription_cycle: grant the full monthly
    //   allowance for the new period, less any allowance the period already
    //   received from the lazy backstop.
    // - anything else (manual, threshold, etc.): skip.
    let (credits, grant_kind) = match billing_reason {
        "subscription_update" => {
            if invoice_amount_cents <= 0 {
                tracing::info!(
                    user_id = %user_id,
                    subscription_id = %subscription_id,
                    billing_reason = %billing_reason,
                    "invoice.paid — non-positive amount on plan change, skipping grant",
                );
                return Ok(());
            }
            let Some(sub) = account.subscription.as_ref() else {
                tracing::warn!(
                    user_id = %user_id,
                    subscription_id = %subscription_id,
                    "invoice.paid — subscription_update without an account subscription, skipping",
                );
                return Ok(());
            };
            let now = chrono::Utc::now();
            let cycle_seconds = (sub.current_period_end - sub.current_period_start).num_seconds();
            let remaining_seconds = (sub.current_period_end - now).num_seconds();
            let already_granted = ledger
                .sum_monthly_allowance_since(&user_id, sub.current_period_start)
                .await?;
            let c = prorated_upgrade_credits(
                plan_credits,
                already_granted,
                cycle_seconds,
                remaining_seconds,
            );
            (c, "prorated")
        }
        "subscription_create" | "subscription_cycle" => {
            // One allowance per period: a lazy backstop grant that already
            // landed in this invoice's period is deducted, never repeated.
            let already_granted = if let Some(start) = invoice_period_start(data) {
                ledger.sum_monthly_allowance_since(&user_id, start).await?
            } else {
                tracing::warn!(
                    user_id = %user_id,
                    subscription_id = %subscription_id,
                    "invoice.paid — no period on invoice, cannot deduct earlier grants",
                );
                0
            };
            (renewal_credits(plan_credits, already_granted), "full")
        }
        other => {
            tracing::info!(
                user_id = %user_id,
                subscription_id = %subscription_id,
                billing_reason = %other,
                "invoice.paid — non-subscription billing_reason, skipping credit grant",
            );
            return Ok(());
        }
    };

    if credits <= 0 {
        tracing::info!(
            user_id = %user_id,
            plan = ?plan,
            plan_credits = %plan_credits,
            billing_reason = %billing_reason,
            grant_kind = %grant_kind,
            subscription_id = %subscription_id,
            "invoice.paid — no credits to grant",
        );
        return Ok(());
    }

    let new_balance = account.balance_cents + credits;
    let tx = CreditTransaction::monthly_allowance(user_id, credits, new_balance);
    let balance = ledger.add_credits(&user_id, credits, &tx).await?;

    // Advance the monthly clock only on full-grant events (renewal / create).
    // For prorated mid-cycle grants we leave last_monthly_grant_at unchanged
    // so the lazy try_monthly_allowance check still fires at the right time
    // if a later invoice.paid is dropped.
    if grant_kind == "full" {
        let patch = AccountPatch {
            last_monthly_grant_at: Some(chrono::Utc::now()),
            ..AccountPatch::default()
        };
        ledger.update_account(&user_id, &patch).await?;
    }

    notices.push(Notice::Balance(
        serde_json::json!({
            "type": "balance.updated",
            "userId": user_id.to_string(),
            "balanceCents": balance,
            "balanceFormatted": format!("${:.2}", balance as f64 / 100.0),
        })
        .to_string(),
    ));

    tracing::info!(
        user_id = %user_id,
        plan = ?plan,
        credits_granted = %credits,
        balance = %balance,
        billing_reason = %billing_reason,
        grant_kind = %grant_kind,
        subscription_id = %subscription_id,
        "invoice.paid — credits granted",
    );

    notices.push(Notice::Track(
        "subscription_payment_received",
        user_id.to_string(),
        serde_json::json!({
            "plan": format!("{plan:?}"),
            "amount_cents": invoice_amount_cents,
            "amount_dollars": invoice_amount_cents as f64 / 100.0,
            "credits_granted": credits,
            "balance_after": balance,
            "billing_reason": billing_reason,
            "grant_kind": grant_kind,
        }),
    ));

    Ok(())
}

/// Handle invoice payment failure — mark subscription as past_due.
async fn handle_payment_failed(
    ledger: &mut Ledger<'_>,
    notices: &mut Vec<Notice>,
    data: &serde_json::Value,
) -> Result<(), ApiError> {
    let invoice_id = data.get("id").and_then(|v| v.as_str()).unwrap_or("unknown");

    if let Some(user_id) = extract_user_id(data, ledger).await? {
        if let Some(account) = ledger.get_account(&user_id).await? {
            if let Some(mut sub) = account.subscription {
                // The row is locked on PostgreSQL, so the subscription read
                // above is current when the patch writes it back.
                sub.status = SubscriptionStatus::PastDue;
                let patch = AccountPatch {
                    subscription: Some(Some(sub)),
                    ..AccountPatch::default()
                };
                ledger.update_account(&user_id, &patch).await?;

                tracing::warn!(user_id = %user_id, invoice_id = %invoice_id, "Payment failed — subscription past_due");

                notices.push(Notice::Track(
                    "payment_failed",
                    user_id.to_string(),
                    serde_json::json!({}),
                ));

                return Ok(());
            }
        }
    }

    tracing::warn!(invoice_id = %invoice_id, "Payment failed — could not resolve user");
    Ok(())
}

// Lago webhook handlers

async fn handle_lago_subscription_started(
    state: &AppState,
    data: &serde_json::Value,
) -> Result<(), ApiError> {
    let subscription = data.get("subscription");

    let external_customer_id = subscription
        .and_then(|s| s.get("external_customer_id"))
        .and_then(|v| v.as_str());

    let plan_code = subscription
        .and_then(|s| s.get("plan_code"))
        .and_then(|v| v.as_str());

    let lago_subscription_id = subscription
        .and_then(|s| s.get("lago_id"))
        .and_then(|v| v.as_str());

    tracing::info!(
        external_customer_id = ?external_customer_id,
        plan_code = ?plan_code,
        lago_subscription_id = ?lago_subscription_id,
        "Lago subscription started"
    );

    // Parse user_id from external_customer_id
    let user_id_str = external_customer_id.ok_or_else(|| {
        ApiError::BadRequest("Missing external_customer_id in subscription".into())
    })?;

    let user_id = user_id_str
        .parse()
        .map_err(|_| ApiError::BadRequest(format!("Invalid user_id: {user_id_str}")))?;

    // Determine plan from plan_code
    let plan = match plan_code {
        Some("pro" | "plan_pro") => Plan::Pro,
        Some("crusader" | "plan_crusader") => Plan::Crusader,
        Some("sage" | "plan_sage") => Plan::Sage,
        // Legacy mappings
        Some("standard" | "plan_standard") => Plan::Pro,
        Some(code) => {
            tracing::warn!(plan_code = %code, "Unknown plan code, treating as Mortal");
            Plan::Mortal
        }
        None => Plan::Mortal,
    };

    // Get monthly credits for this plan
    let monthly_credits = plan.monthly_credits();

    if monthly_credits == 0 {
        tracing::debug!(
            user_id = %user_id_str,
            plan_code = ?plan_code,
            "Plan has no monthly credits to grant"
        );
        return Ok(());
    }

    // Get or create account
    if state.store.get_account(&user_id)?.is_none() {
        tracing::warn!(
            user_id = %user_id_str,
            "Account not found for Lago subscription, creating new account"
        );
    }
    let account = state.store.get_or_create_account(&user_id)?;

    // Create transaction for subscription credits
    let new_balance = account.balance_cents + monthly_credits;
    let plan_name = format!("{plan:?}");
    let tx =
        CreditTransaction::subscription_grant(user_id, monthly_credits, new_balance, &plan_name);

    // Add credits
    let balance = state.store.add_credits(&user_id, monthly_credits, &tx)?;

    // Broadcast balance update to WebSocket clients
    #[allow(clippy::cast_precision_loss)]
    let _ = state.balance_tx.send(
        serde_json::json!({
            "type": "balance.updated",
            "userId": user_id_str,
            "balanceCents": balance,
            "balanceFormatted": format!("${:.2}", balance as f64 / 100.0),
        })
        .to_string(),
    );

    tracing::info!(
        user_id = %user_id_str,
        plan = ?plan,
        credits_granted = %monthly_credits,
        new_balance = %balance,
        transaction_id = %tx.id,
        "Monthly subscription credits granted"
    );

    Ok(())
}

/// Handle Lago subscription termination.
///
/// # Current Behavior
///
/// This handler logs the subscription termination. Since credits are granted
/// at subscription start (via `handle_lago_subscription_started`), termination
/// does not automatically revoke credits - users keep their remaining balance.
///
/// # Design Decision
///
/// Credits are not revoked on cancellation because:
/// 1. Users may have purchased additional credits beyond their subscription grant
/// 2. It provides a better user experience (no surprise credit loss)
/// 3. Remaining credits will naturally deplete through usage
///
/// If credit revocation is needed, implement logic to:
/// - Calculate and revoke only the pro-rated unused subscription credits
/// - Preserve any purchased credits
async fn handle_lago_subscription_terminated(
    _state: &AppState,
    data: &serde_json::Value,
) -> Result<(), ApiError> {
    let external_customer_id = data
        .get("subscription")
        .and_then(|s| s.get("external_customer_id"))
        .and_then(|v| v.as_str());

    // NOTE: We intentionally do not revoke credits on termination.
    // Users keep their remaining balance until depleted through usage.
    tracing::info!(
        external_customer_id = ?external_customer_id,
        "Lago subscription terminated (credits retained)"
    );

    Ok(())
}

async fn handle_lago_invoice_created(
    _state: &AppState,
    data: &serde_json::Value,
) -> Result<(), ApiError> {
    let invoice_id = data
        .get("invoice")
        .and_then(|i| i.get("lago_id"))
        .and_then(|v| v.as_str());

    tracing::info!(
        invoice_id = ?invoice_id,
        "Lago invoice created"
    );

    Ok(())
}

async fn handle_lago_usage_threshold(
    _state: &AppState,
    data: &serde_json::Value,
) -> Result<(), ApiError> {
    let subscription_id = data
        .get("subscription")
        .and_then(|s| s.get("lago_id"))
        .and_then(|v| v.as_str());

    tracing::info!(
        subscription_id = ?subscription_id,
        "Lago usage threshold reached"
    );

    Ok(())
}

// ============================================================================
// Signature Verification Helpers
// ============================================================================

/// Verify Lago webhook signature using HMAC-SHA256.
///
/// Lago signs webhooks with HMAC-SHA256 using the webhook secret.
/// The signature header contains the hex-encoded signature.
fn verify_lago_signature(body: &str, signature: &str, secret: &str) -> Result<(), String> {
    let expected = hmac_sha256_hex(secret, body);

    // Use constant-time comparison to prevent timing attacks
    if constant_time_eq(&expected, signature) {
        Ok(())
    } else {
        Err("Signature mismatch".into())
    }
}

/// Sync subscription pro status to zos-api.
///
/// Calls zos-api's internal billing endpoint to update the user's
/// `isZeroPro` flag. Any paid tier (Pro/Crusader/Sage) sets it to true,
/// Mortal (or no subscription) sets it to false.
///
/// Fire-and-forget: logs errors but does not fail the webhook handler.
pub(super) fn sync_pro_status_to_zos(
    state: &AppState,
    user_id: &z_billing_core::UserId,
    is_pro: bool,
) {
    let zos_url = match &state.config.zos_api_url {
        Some(url) => url.clone(),
        None => return, // Not configured, skip silently
    };
    let zos_token = match &state.config.zos_api_internal_token {
        Some(token) => token.clone(),
        None => return,
    };

    let url = format!("{}/internal/billing/pro-status-changed", zos_url);
    let user_id_str = user_id.to_string();

    tokio::spawn(async move {
        let client = reqwest::Client::new();
        match client
            .post(&url)
            .header("x-internal-token", &zos_token)
            .json(&serde_json::json!({
                "userId": user_id_str,
                "isZeroPro": is_pro,
            }))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                tracing::info!(
                    user_id = %user_id_str,
                    is_pro = %is_pro,
                    "Synced pro status to zos-api"
                );
            }
            Ok(resp) => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                tracing::warn!(
                    user_id = %user_id_str,
                    status = %status,
                    body = %body,
                    "Failed to sync pro status to zos-api"
                );
            }
            Err(err) => {
                tracing::warn!(
                    user_id = %user_id_str,
                    error = %err,
                    "Failed to sync pro status to zos-api"
                );
            }
        }
    });
}

#[cfg(test)]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
mod tests {
    use super::*;

    // ----- renewal_credits / invoice_period_start -----

    #[test]
    fn renewal_credits_deducts_allowance_already_in_period() {
        for (plan_credits, already, expected) in [
            (5_000, 0, 5_000),      // nothing yet: full allowance
            (5_000, 5_000, 0),      // lazy backstop got there first
            (12_000, 5_000, 7_000), // upgraded at renewal: top up the difference
            (5_000, 12_000, 0),     // downgraded at renewal: never negative
        ] {
            assert_eq!(
                renewal_credits(plan_credits, already),
                expected,
                "plan {plan_credits}, already {already}",
            );
        }
    }

    #[test]
    fn invoice_period_start_reads_plan_line_then_invoice_period_end() {
        let line = |amount: i64, start: i64| serde_json::json!({"amount": amount, "price": {"id": "p"}, "period": {"start": start}});
        let cases = [
            // Plan line (largest positive amount) wins over a proration line.
            (
                serde_json::json!({"period_end": 10, "lines": {"data": [line(-50, 20), line(100, 30)]}}),
                Some(30),
            ),
            // Line without a period falls back to the invoice's period_end.
            (
                serde_json::json!({"period_end": 10, "lines": {"data": [{"amount": 100, "price": {"id": "p"}}]}}),
                Some(10),
            ),
            (serde_json::json!({"period_end": 10}), Some(10)),
            (serde_json::json!({}), None),
        ];
        for (invoice, expected) in cases {
            assert_eq!(
                invoice_period_start(&invoice).map(|t| t.timestamp()),
                expected,
                "{invoice}",
            );
        }
    }

    // ----- prorated_upgrade_credits -----

    #[test]
    fn prorated_upgrade_credits_basic_upgrade_with_prior_grant() {
        // Pro → Crusader: (12,000 − 5,000) × (1.89 / 30) ≈ 441
        let cycle = 30 * 86_400_i64;
        let remaining = (1.89_f64 * 86_400_f64) as i64;
        let credits = prorated_upgrade_credits(12_000, 5_000, cycle, remaining);
        assert!(
            (credits - 441).abs() <= 1,
            "expected credits ≈ 441, got {credits}",
        );
    }

    #[test]
    fn prorated_upgrade_credits_no_prior_grant_returns_full_proration() {
        // Edge case: no prior grant in cycle → grant full new-tier × ratio.
        let cycle = 30 * 86_400_i64;
        let remaining = 10 * 86_400_i64;
        let credits = prorated_upgrade_credits(12_000, 0, cycle, remaining);
        assert_eq!(credits, 4_000); // 12_000 × 10/30
    }

    #[test]
    fn prorated_upgrade_credits_zero_remaining_returns_zero() {
        let cycle = 30 * 86_400_i64;
        assert_eq!(prorated_upgrade_credits(12_000, 5_000, cycle, 0), 0);
    }

    #[test]
    fn prorated_upgrade_credits_negative_remaining_clamps_to_zero() {
        let cycle = 30 * 86_400_i64;
        assert_eq!(prorated_upgrade_credits(12_000, 5_000, cycle, -10_000), 0);
    }

    #[test]
    fn prorated_upgrade_credits_zero_or_negative_cycle_returns_zero() {
        assert_eq!(prorated_upgrade_credits(12_000, 5_000, 0, 86_400), 0);
        assert_eq!(prorated_upgrade_credits(12_000, 5_000, -1, 86_400), 0);
    }

    #[test]
    fn prorated_upgrade_credits_full_cycle_returns_full_diff() {
        // remaining == cycle → ratio = 1.0 → diff = plan − already.
        let cycle = 30 * 86_400_i64;
        assert_eq!(prorated_upgrade_credits(12_000, 5_000, cycle, cycle), 7_000);
    }

    #[test]
    fn prorated_upgrade_credits_remaining_exceeds_cycle_clamps_to_full_diff() {
        // Defensive: a remaining > cycle should never happen, but ratio clamps to 1.0.
        let cycle = 30 * 86_400_i64;
        assert_eq!(
            prorated_upgrade_credits(12_000, 5_000, cycle, cycle * 2),
            7_000
        );
    }

    #[test]
    fn prorated_upgrade_credits_already_granted_equals_plan_returns_zero() {
        // No remaining differential to grant.
        let cycle = 30 * 86_400_i64;
        let remaining = 10 * 86_400_i64;
        assert_eq!(
            prorated_upgrade_credits(12_000, 12_000, cycle, remaining),
            0
        );
    }

    #[test]
    fn prorated_upgrade_credits_already_granted_exceeds_plan_returns_zero() {
        // Downgrade-like input: already-granted > new-tier-credits → no grant.
        let cycle = 30 * 86_400_i64;
        let remaining = 10 * 86_400_i64;
        assert_eq!(prorated_upgrade_credits(5_000, 12_000, cycle, remaining), 0);
    }

    #[test]
    fn prorated_upgrade_credits_short_calendar_month() {
        // Cycle anchored Jan 31 → Feb 28: 28-day cycle.
        // Pro → Crusader with 5 days remaining: (12,000 − 5,000) × (5/28) ≈ 1250.
        let cycle = 28 * 86_400_i64;
        let remaining = 5 * 86_400_i64;
        let credits = prorated_upgrade_credits(12_000, 5_000, cycle, remaining);
        assert!(
            (credits - 1250).abs() <= 1,
            "expected credits ≈ 1250, got {credits}",
        );
    }

    // ----- plan_from_invoice_lines_with_resolver -----

    fn test_resolver(item: PriceRef<'_>) -> Option<Plan> {
        Some(match item.price.unwrap_or_default() {
            "price_pro" => Plan::Pro,
            "price_crusader" => Plan::Crusader,
            "price_sage" => Plan::Sage,
            _ => Plan::Mortal,
        })
    }

    #[test]
    fn plan_from_invoice_lines_picks_largest_positive() {
        // Proration invoice: negative line for unused old tier + positive line for new tier.
        let data = serde_json::json!({
            "lines": {
                "data": [
                    {"amount": -63, "price": {"id": "price_pro"}},
                    {"amount": 378, "price": {"id": "price_crusader"}}
                ]
            }
        });
        let plan = plan_from_invoice_lines_with_resolver(&data, test_resolver);
        assert_eq!(plan, Some(Plan::Crusader));
    }

    #[test]
    fn plan_from_invoice_lines_picks_largest_among_multiple_positive() {
        let data = serde_json::json!({
            "lines": {
                "data": [
                    {"amount": 100, "price": {"id": "price_pro"}},
                    {"amount": 6000, "price": {"id": "price_crusader"}},
                    {"amount": 200, "price": {"id": "price_pro"}}
                ]
            }
        });
        let plan = plan_from_invoice_lines_with_resolver(&data, test_resolver);
        assert_eq!(plan, Some(Plan::Crusader));
    }

    #[test]
    fn plan_from_invoice_lines_no_positive_returns_none() {
        let data = serde_json::json!({
            "lines": {
                "data": [
                    {"amount": -500, "price": {"id": "price_pro"}},
                    {"amount": -300, "price": {"id": "price_crusader"}}
                ]
            }
        });
        let plan = plan_from_invoice_lines_with_resolver(&data, test_resolver);
        assert_eq!(plan, None);
    }

    #[test]
    fn plan_from_invoice_lines_empty_data_returns_none() {
        let data = serde_json::json!({"lines": {"data": []}});
        let plan = plan_from_invoice_lines_with_resolver(&data, test_resolver);
        assert_eq!(plan, None);
    }

    #[test]
    fn plan_from_invoice_lines_missing_lines_returns_none() {
        let data = serde_json::json!({});
        let plan = plan_from_invoice_lines_with_resolver(&data, test_resolver);
        assert_eq!(plan, None);
    }

    #[test]
    fn plan_from_invoice_lines_lines_without_price_skipped() {
        let data = serde_json::json!({
            "lines": {
                "data": [
                    {"amount": 1000},
                    {"amount": 500, "price": {"id": "price_pro"}}
                ]
            }
        });
        let plan = plan_from_invoice_lines_with_resolver(&data, test_resolver);
        // Line without price is filtered out; only the price_pro line remains.
        assert_eq!(plan, Some(Plan::Pro));
    }
}
