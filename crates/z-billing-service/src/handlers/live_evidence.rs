//! Read-only, post-authorization reconciliation. Session creation must bind the native
//! customer, holder UUID (client_reference_id and metadata.user_id), and metadata.operator_run_id.
use crate::AppState;
use axum::http::StatusCode;
use serde_json::Value;
use std::time::Duration;
use z_billing_core::{
    Account, CreditTransaction, Plan, SubscriptionStatus, TransactionType, UserId,
};

const PENDING: &str =
    "Pending: settlement or durable native evidence is not yet available. Do not retry payment.";
const DIVERGENT: &str =
    "Divergent: evidence does not match the authorized workflow. Stop and investigate.";
const PURCHASE: &str =
    "Verified: USD $5 captured and exactly one corresponding native 500-cent purchase recorded.";
const PRO: &str = "Verified: USD $20 initial invoice paid and corresponding active native Pro subscription recorded. Monthly credit grant not independently verified.";

fn id(value: &str, prefix: &str) -> bool {
    value.len() <= 255
        && value.strip_prefix(prefix).is_some_and(|s| {
            !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

// Pin the API shape providing invoice.payment_intent; never follow a redirect with credentials.
async fn session_read(key: &str, session: &str) -> Result<Value, StatusCode> {
    if !id(session, "cs_live_") {
        return Err(StatusCode::BAD_REQUEST);
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let response = client
        .get(format!(
            "https://api.stripe.com/v1/checkout/sessions/{session}"
        ))
        .bearer_auth(key)
        .header("Stripe-Version", "2024-06-20")
        .query(&[
            ("expand[]", "payment_intent.latest_charge"),
            ("expand[]", "invoice.payment_intent.latest_charge"),
            ("expand[]", "line_items"),
            ("expand[]", "customer"),
        ])
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(StatusCode::NOT_FOUND);
    }
    if !response.status().is_success() {
        return Err(StatusCode::BAD_GATEWAY);
    }
    response.json().await.map_err(|_| StatusCode::BAD_GATEWAY)
}

#[derive(Debug, PartialEq)]
enum Paid<'a> {
    Purchase,
    Pro(&'a str),
}

fn scoped(v: &Value, object: &str, customer: &str) -> bool {
    v["object"] == object && v["livemode"] == true && v["customer"] == customer
}

fn captured(pi: &Value, customer: &str, amount: i64) -> bool {
    let ch = &pi["latest_charge"];
    scoped(pi, "payment_intent", customer)
        && pi["id"].as_str().is_some_and(|s| id(s, "pi_"))
        && pi["status"] == "succeeded"
        && pi["currency"] == "usd"
        && pi["amount"] == amount
        && pi["amount_received"] == amount
        && scoped(ch, "charge", customer)
        && ch["id"].as_str().is_some_and(|s| id(s, "ch_"))
        && ch["payment_intent"] == pi["id"]
        && ch["status"] == "succeeded"
        && ch["paid"] == true
        && ch["captured"] == true
        && ch["currency"] == "usd"
        && ch["amount"] == amount
        && ch["amount_captured"] == amount
        && ch["amount_refunded"] == 0
        && ch["disputed"] == false
}

fn evidence<'a>(
    s: &'a Value,
    session: &str,
    user: &UserId,
    customer: &str,
    holder: &str,
    run: &str,
    price: Option<&str>,
) -> Result<Paid<'a>, &'static str> {
    let uuid = user.to_string();
    let owner = &s["customer"];
    if s["object"] != "checkout.session"
        || s["livemode"] != true
        || super::live_customer::verify_customer(owner, customer, user, holder).is_err()
        || s["id"] != session
        || s["client_reference_id"] != uuid
        || s["metadata"]["user_id"] != uuid
        || s["metadata"]["operator_run_id"] != run
    {
        return Err(DIVERGENT);
    }
    let (kind, amount) = match s["mode"].as_str() {
        Some("payment") if s["metadata"]["credits_amount"] == "500" => (false, 500),
        Some("subscription") => (true, 2000),
        _ => return Err(DIVERGENT),
    };
    if s["amount_total"] != amount || s["currency"] != "usd" {
        return Err(DIVERGENT);
    }
    match (s["status"].as_str(), s["payment_status"].as_str()) {
        (Some("open" | "complete"), Some("unpaid")) => return Err(PENDING),
        (Some("complete"), Some("paid")) => (),
        _ => return Err(DIVERGENT),
    }
    if !kind {
        return captured(&s["payment_intent"], customer, amount)
            .then_some(Paid::Purchase)
            .ok_or(DIVERGENT);
    }
    let sub = s["subscription"]
        .as_str()
        .filter(|v| id(v, "sub_"))
        .ok_or(DIVERGENT)?;
    let inv = &s["invoice"];
    let items = &s["line_items"];
    let line = &items["data"][0];
    let p = &line["price"];
    if !scoped(inv, "invoice", customer)
        || !inv["id"].as_str().is_some_and(|s| id(s, "in_"))
        || inv["subscription"] != sub
        || inv["billing_reason"] != "subscription_create"
        || inv["status"] != "paid"
        || inv["paid"] != true
        || inv["paid_out_of_band"] != false
        || inv["currency"] != "usd"
        || inv["amount_paid"] != amount
        || inv["total"] != amount
        || !captured(&inv["payment_intent"], customer, amount)
        || items["has_more"] != false
        || items["data"].as_array().map(Vec::len) != Some(1)
        || line["quantity"] != 1
        || !price.is_some_and(|v| id(v, "price_") && p["id"] == v)
        || p["unit_amount"] != amount
        || p["currency"] != "usd"
        || p["recurring"]["interval"] != "month"
        || p["recurring"]["interval_count"] != 1
    {
        return Err(DIVERGENT);
    }
    Ok(Paid::Pro(sub))
}

fn native_pro(account: &Account, expected: &str) -> &'static str {
    match &account.subscription {
        None => PENDING,
        Some(s)
            if s.stripe_subscription_id.as_deref() == Some(expected)
                && s.plan == Plan::Pro
                && s.status == SubscriptionStatus::Active =>
        {
            PRO
        }
        Some(_) => DIVERGENT,
    }
}

// The native checkout writer embeds the session ID in a server-generated description.
// Compare the entire delimited ID, never a substring, amount alone, or account balance.
fn purchase_row(tx: &CreditTransaction, session: &str, user: &UserId) -> Option<bool> {
    let suffix = format!(" (session: {session})");
    tx.description.strip_suffix(&suffix).map(|prefix| {
        prefix == "Purchased $5.00 credits via Stripe"
            && tx.user_id == *user
            && tx.transaction_type == TransactionType::Purchase
            && tx.amount_cents == 500
    })
}

fn native_purchase(rows: &[CreditTransaction], user: &UserId, session: &str) -> &'static str {
    let mut matches = rows
        .iter()
        .filter_map(|row| purchase_row(row, session, user));
    match (matches.next(), matches.next()) {
        (None, None) => PENDING,
        (Some(true), None) => PURCHASE,
        _ => DIVERGENT,
    }
}

pub(super) async fn verify(
    state: &AppState,
    user: &UserId,
    holder: &str,
    session: &str,
) -> Result<String, StatusCode> {
    let key = state
        .config
        .stripe_api_key
        .as_deref()
        .filter(|v| id(v, "sk_live_") || id(v, "rk_live_"))
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let run = std::env::var("BILLING_LIVE_RUN_ID")
        .ok()
        .filter(|v| uuid::Uuid::parse_str(v).is_ok())
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let account = state
        .store
        .get_account(user)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let Some(customer) = account
        .stripe_customer_id
        .as_deref()
        .filter(|s| id(s, "cus_"))
    else {
        return Ok(DIVERGENT.into());
    };
    if account.user_id != *user {
        return Ok(DIVERGENT.into());
    }
    let s = session_read(key, session).await?;
    let price = std::env::var("STRIPE_PRICE_PRO").ok();
    let summary = match evidence(&s, session, user, customer, holder, &run, price.as_deref()) {
        Err(status) => status,
        Ok(Paid::Pro(sub)) => native_pro(&account, sub),
        Ok(Paid::Purchase) => {
            // Read one bounded snapshot. Offset pagination can skip or duplicate rows
            // if a webhook posts a transaction between pages.
            const MAX_ROWS: usize = 10_000;
            let rows = state
                .store
                .list_transactions_by_user(user, MAX_ROWS + 1, 0)
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            if rows.len() > MAX_ROWS {
                return Err(StatusCode::SERVICE_UNAVAILABLE);
            }
            native_purchase(&rows, user, session)
        }
    };
    Ok(summary.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SESSION: &str = "cs_live_fixture";
    const RUN: &str = "fc53bb3b-306b-4a56-8267-6d089e221b7a";
    const HOLDER: &str = "fa642fb9-5960-4dd7-9712-27903092641c";
    const CUSTOMER: &str = "cus_fixture";

    fn fixture(subscription: bool) -> Value {
        let amount = if subscription { 2000 } else { 500 };
        let intent = json!({"object":"payment_intent","id":"pi_fixture","livemode":true,"customer":CUSTOMER,"status":"succeeded","currency":"usd","amount":amount,"amount_received":amount,"latest_charge":{
            "object":"charge","id":"ch_fixture","payment_intent":"pi_fixture","livemode":true,"customer":CUSTOMER,"status":"succeeded","paid":true,"captured":true,"currency":"usd","amount":amount,"amount_captured":amount,"amount_refunded":0,"disputed":false
        }});
        let mut s = json!({"object":"checkout.session","livemode":true,"id":SESSION,"customer":{"object":"customer","id":CUSTOMER,"livemode":true,"metadata":{"user_id":HOLDER}},"metadata":{"user_id":HOLDER,"operator_run_id":RUN},"client_reference_id":HOLDER,"currency":"usd","amount_total":amount,"status":"complete","payment_status":"paid"});
        if subscription {
            s["mode"] = json!("subscription");
            s["subscription"] = json!("sub_fixture");
            s["invoice"] = json!({"object":"invoice","id":"in_fixture","livemode":true,"customer":CUSTOMER,"billing_reason":"subscription_create","subscription":"sub_fixture","currency":"usd","amount_paid":amount,"total":amount,"status":"paid","paid":true,"paid_out_of_band":false,"payment_intent":intent});
            s["line_items"] = json!({"has_more":false,"data":[{"quantity":1,"price":{"id":"price_pro","unit_amount":amount,"currency":"usd","recurring":{"interval":"month","interval_count":1}}}]});
        } else {
            s["mode"] = json!("payment");
            s["metadata"]["credits_amount"] = json!("500");
            s["payment_intent"] = intent;
        }
        s
    }

    fn check(s: &Value) -> Result<Paid<'_>, &'static str> {
        evidence(
            s,
            SESSION,
            &HOLDER.parse().unwrap(),
            CUSTOMER,
            "compat-holder",
            RUN,
            Some("price_pro"),
        )
    }

    #[test]
    fn purchase_requires_scoped_captured_payment() {
        let s = fixture(false);
        assert_eq!(check(&s), Ok(Paid::Purchase));
        for (path, value) in [
            ("/id", json!("cs_live_other")),
            ("/livemode", json!(false)),
            ("/customer/id", json!("cus_other")),
            ("/customer/metadata/user_id", json!(RUN)),
            ("/metadata/operator_run_id", json!(HOLDER)),
            ("/client_reference_id", json!(RUN)),
            ("/metadata/user_id", json!(RUN)),
            ("/metadata/credits_amount", json!("5000")),
            ("/amount_total", json!(501)),
            ("/currency", json!("eur")),
            ("/payment_intent/status", json!("processing")),
            ("/payment_intent/latest_charge/captured", json!(false)),
            (
                "/payment_intent/latest_charge/payment_intent",
                json!("pi_other"),
            ),
            ("/payment_intent/latest_charge/amount_refunded", json!(1)),
        ] {
            let mut bad = s.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert_eq!(check(&bad), Err(DIVERGENT), "{path}");
        }
        let mut unpaid = s;
        unpaid["payment_status"] = json!("unpaid");
        unpaid["status"] = json!("open");
        assert_eq!(check(&unpaid), Err(PENDING));
    }

    #[test]
    fn compat_customer_still_requires_native_checkout_identity() {
        let mut s = fixture(false);
        s["customer"]["metadata"] = json!({"zeroUserId":"compat-holder"});
        assert_eq!(check(&s), Ok(Paid::Purchase));
        s["metadata"]["user_id"] = json!("compat-holder");
        assert_eq!(check(&s), Err(DIVERGENT));
    }

    #[test]
    fn pro_requires_matching_paid_invoice_and_monthly_price() {
        let s = fixture(true);
        assert_eq!(check(&s), Ok(Paid::Pro("sub_fixture")));
        for (path, value) in [
            ("/invoice/customer", json!("cus_other")),
            ("/invoice/subscription", json!("sub_other")),
            ("/invoice/paid_out_of_band", json!(true)),
            ("/invoice/status", json!("open")),
            (
                "/invoice/payment_intent/latest_charge/amount_captured",
                json!(0),
            ),
            ("/line_items/data/0/price/id", json!("price_other")),
            (
                "/line_items/data/0/price/recurring/interval_count",
                json!(12),
            ),
        ] {
            let mut bad = s.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert_eq!(check(&bad), Err(DIVERGENT), "{path}");
        }
    }

    #[test]
    fn entitlement_requires_the_actual_active_native_subscription() {
        let mut account = Account::new(HOLDER.parse().unwrap());
        assert_eq!(native_pro(&account, "sub_fixture"), PENDING);
        account.subscription = Some(serde_json::from_value(json!({
            "stripe_subscription_id":"sub_fixture", "plan":"pro", "status":"active",
            "current_period_start":"2025-01-01T00:00:00Z", "current_period_end":"2025-02-01T00:00:00Z",
            "created_at":"2025-01-01T00:00:00Z"
        })).unwrap());
        assert_eq!(native_pro(&account, "sub_fixture"), PRO);
        assert_eq!(native_pro(&account, "sub_other"), DIVERGENT);
        account.subscription.as_mut().unwrap().plan = Plan::Mortal;
        assert_eq!(native_pro(&account, "sub_fixture"), DIVERGENT);
    }

    #[test]
    fn native_purchase_requires_exact_external_reference() {
        let user = HOLDER.parse().unwrap();
        let mut tx = CreditTransaction::purchase(
            user,
            500,
            700,
            format!("Purchased $5.00 credits via Stripe (session: {SESSION})"),
        );
        assert_eq!(native_purchase(&[], &user, SESSION), PENDING);
        assert_eq!(
            native_purchase(std::slice::from_ref(&tx), &user, SESSION),
            PURCHASE
        );
        assert_eq!(
            native_purchase(&[tx.clone(), tx.clone()], &user, SESSION),
            DIVERGENT
        );
        assert_eq!(purchase_row(&tx, SESSION, &user), Some(true));
        assert_eq!(purchase_row(&tx, "cs_live_fix", &user), None);
        tx.amount_cents = 1;
        assert_eq!(purchase_row(&tx, SESSION, &user), Some(false));
        assert!(!id("cs_live_../other", "cs_live_"));
    }
}
