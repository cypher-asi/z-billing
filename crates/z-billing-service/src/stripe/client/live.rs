//! Live-mode Stripe calls for the operator console: fixed hosted Checkout
//! offers, the holder's live customer and the hosted Customer Portal.
//!
//! Every call refuses a key that is not live (`sk_live_`/`rk_live_`) before
//! anything is sent, and every answer must say `livemode: true`, so a test key
//! or a test-mode object can never pass for a live one. Nothing here charges
//! inline or in the background: the holder confirms each payment on a
//! Stripe-hosted page, and the signed `/webhooks/stripe` delivery settles it.
use super::{StripeClient, StripeError};
use chrono::{DateTime, Months, Utc};
use serde_json::Value;
use uuid::Uuid;

/// One-time credit offer: USD 5.00 for 500 credit cents.
pub(crate) const CREDIT_OFFER_CENTS: i64 = 500;
/// Pro offer: USD 20.00 every month until cancelled.
pub(crate) const PRO_OFFER_CENTS: i64 = 2000;
/// How long a hosted Checkout session stays open (Stripe allows 30 min to 24 h).
const CHECKOUT_LIFETIME_MINUTES: i64 = 60;

fn invalid(message: &str) -> StripeError {
    StripeError::Configuration(message.into())
}

fn stripe_id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|id| {
        !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

fn check_price(price: &Value, id: &str) -> Result<(), StripeError> {
    let recurring = &price["recurring"];
    let exact = price.get("unit_amount_decimal").is_none_or(|v| {
        v.as_str().is_some_and(|s| {
            s == "2000"
                || s.strip_prefix("2000.").is_some_and(|fraction| {
                    !fraction.is_empty() && fraction.bytes().all(|b| b == b'0')
                })
        })
    });
    if price["id"] == id
        && price["object"] == "price"
        && price["active"] == true
        && price["livemode"] == true
        && price["type"] == "recurring"
        && price["currency"] == "usd"
        && price["billing_scheme"] == "per_unit"
        && price["unit_amount"].as_i64() == Some(PRO_OFFER_CENTS)
        && exact
        && [
            "tiers",
            "tiers_mode",
            "transform_quantity",
            "custom_unit_amount",
        ]
        .iter()
        .all(|k| price[*k].is_null())
        && recurring["interval"] == "month"
        && recurring["interval_count"].as_i64() == Some(1)
        && recurring["usage_type"] == "licensed"
        && recurring["meter"].is_null()
        && recurring["aggregate_usage"].is_null()
        && recurring["trial_period_days"].is_null()
    {
        Ok(())
    } else {
        Err(invalid(
            "Expected an active fixed live USD 20 monthly Pro price",
        ))
    }
}

/// A fixed live Checkout offer for one native account.
pub(crate) struct LiveCheckout<'a> {
    /// `true` for Pro, `false` for the one-time credit purchase.
    pub subscription: bool,
    /// Native account (UUID) the payment settles to.
    pub user: &'a str,
    /// The account's live Stripe customer (`cus_...`).
    pub customer: &'a str,
    /// Pro price ID (ignored for the credit purchase).
    pub price: &'a str,
    /// Return URL after payment.
    pub success: &'a str,
    /// Return URL when the holder leaves Checkout.
    pub cancel: &'a str,
    /// One console click (UUID). Scopes the idempotency key and is recorded as metadata.
    pub action: &'a str,
}

impl LiveCheckout<'_> {
    fn mode(&self) -> &'static str {
        if self.subscription {
            "subscription"
        } else {
            "payment"
        }
    }

    fn amount(&self) -> i64 {
        if self.subscription {
            PRO_OFFER_CENTS
        } else {
            CREDIT_OFFER_CENTS
        }
    }

    fn key(&self) -> Result<String, StripeError> {
        let user = Uuid::parse_str(self.user).map_err(|_| invalid("Invalid native user ID"))?;
        let action =
            Uuid::parse_str(self.action).map_err(|_| invalid("Invalid console action ID"))?;
        Ok(format!("operator-console:{action}:{user}:{}", self.mode()))
    }

    fn form(&self, now: DateTime<Utc>) -> Result<Vec<(&'static str, String)>, StripeError> {
        if !stripe_id(self.customer, "cus_") {
            return Err(invalid("Expected a fixed Stripe customer ID"));
        }
        let expires_at = now + chrono::Duration::minutes(CHECKOUT_LIFETIME_MINUTES);
        let mut fields = vec![
            ("expires_at", expires_at.timestamp().to_string()),
            ("mode", self.mode().into()),
            ("ui_mode", "hosted".into()),
            ("currency", "usd".into()),
            ("customer", self.customer.into()),
            ("client_reference_id", self.user.into()),
            ("metadata[operator_action_id]", self.action.into()),
            ("metadata[user_id]", self.user.into()),
            ("success_url", self.success.into()),
            ("cancel_url", self.cancel.into()),
            ("payment_method_types[0]", "card".into()),
            ("adaptive_pricing[enabled]", "false".into()),
            ("allow_promotion_codes", "false".into()),
            ("line_items[0][quantity]", "1".into()),
        ];
        let terms = if self.subscription {
            if !stripe_id(self.price, "price_") {
                return Err(invalid("Expected a Stripe price ID"));
            }
            // Default anchor is payment at Checkout, with no trial or partial first period.
            let renewal = now
                .date_naive()
                .checked_add_months(Months::new(1))
                .ok_or_else(|| invalid("Invalid renewal date"))?;
            fields.extend([
                ("subscription_data[metadata][operator_action_id]", self.action.into()),
                ("line_items[0][price]", self.price.into()),
                ("subscription_data[metadata][user_id]", self.user.into()),
            ]);
            format!("Pro: USD $20.00 today. Renews on {renewal} (UTC) at USD $20.00 and monthly thereafter until canceled.")
        } else {
            // The native ledger settles checkout.session.completed, not the PaymentIntent.
            fields.extend([
                ("metadata[credits_amount]", CREDIT_OFFER_CENTS.to_string()),
                ("line_items[0][price_data][currency]", "usd".into()),
                (
                    "line_items[0][price_data][unit_amount]",
                    CREDIT_OFFER_CENTS.to_string(),
                ),
                (
                    "line_items[0][price_data][product_data][name]",
                    "Z Credits".into(),
                ),
            ]);
            "Pay USD $5.00 once for $5.00 in Z Credits. No recurring charge.".into()
        };
        fields.push(("custom_text[submit][message]", terms));
        Ok(fields)
    }

    fn hosted_url(&self, session: &Value) -> Result<String, StripeError> {
        if session["object"] != "checkout.session"
            || session["livemode"] != true
            || session["customer"] != self.customer
            || session["mode"] != self.mode()
            || session["client_reference_id"] != self.user
            || session["currency"] != "usd"
            || session["amount_total"].as_i64() != Some(self.amount())
        {
            return Err(invalid("Unexpected live Checkout session terms"));
        }
        session["url"]
            .as_str()
            .filter(|url| url.starts_with("https://checkout.stripe.com/"))
            .map(str::to_owned)
            .ok_or_else(|| invalid("Missing Stripe-hosted Checkout URL"))
    }
}

/// Accept only a live, undeleted customer that is not bound to another account.
fn check_customer(customer: &Value, id: &str, user: &str) -> Result<(), StripeError> {
    let bound = customer["metadata"]["user_id"].as_str();
    if customer["object"] != "customer"
        || customer["id"] != id
        || customer["livemode"] != true
        || !(customer["deleted"].is_null() || customer["deleted"] == false)
        || bound.is_some_and(|bound| bound != user)
    {
        return Err(invalid(
            "The account's Stripe customer is not a live customer of this account",
        ));
    }
    Ok(())
}

fn portal_url(session: &Value, customer: &str) -> Result<String, StripeError> {
    if session["object"] != "billing_portal.session"
        || session["livemode"] != true
        || session["customer"] != customer
    {
        return Err(invalid("Unexpected live Customer Portal session"));
    }
    session["url"]
        .as_str()
        .filter(|url| url.starts_with("https://billing.stripe.com/"))
        .map(str::to_owned)
        .ok_or_else(|| invalid("Missing Stripe-hosted Portal URL"))
}

impl StripeClient {
    fn require_live_key(&self) -> Result<(), StripeError> {
        if self.is_live() {
            Ok(())
        } else {
            Err(invalid("Live billing requires a live Stripe key"))
        }
    }

    /// Check `price_id` at Stripe: an active live USD 20.00 monthly per-unit price.
    pub(crate) async fn live_pro_terms(&self, price_id: &str) -> Result<(), StripeError> {
        self.require_live_key()?;
        check_price(&self.get_price(price_id).await?, price_id)
    }

    /// Check that `customer_id` is a live customer usable for `user_id`.
    pub(crate) async fn live_customer(
        &self,
        customer_id: &str,
        user_id: &str,
    ) -> Result<(), StripeError> {
        self.require_live_key()?;
        if !stripe_id(customer_id, "cus_") {
            return Err(invalid("Expected a fixed Stripe customer ID"));
        }
        let response = self
            .client
            .get(format!("{}/customers/{customer_id}", self.base_url))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .send()
            .await?;
        check_customer(&self.handle_response(response).await?, customer_id, user_id)
    }

    /// Create the live customer for `user_id`. Idempotent per account for
    /// Stripe's key window, so a repeated click does not create a second one.
    pub(crate) async fn create_live_customer(&self, user_id: &str) -> Result<String, StripeError> {
        self.require_live_key()?;
        let user = Uuid::parse_str(user_id).map_err(|_| invalid("Invalid native user ID"))?;
        let response = self
            .client
            .post(format!("{}/customers", self.base_url))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .header("Idempotency-Key", format!("operator-console-customer:{user}"))
            .form(&[("metadata[user_id]", user.to_string())])
            .send()
            .await?;
        let customer: Value = self.handle_response(response).await?;
        let id = customer["id"]
            .as_str()
            .filter(|id| stripe_id(id, "cus_"))
            .ok_or_else(|| invalid("Stripe returned no customer ID"))?
            .to_owned();
        check_customer(&customer, &id, user_id)?;
        Ok(id)
    }

    /// Create a fixed live hosted Checkout session and return its URL.
    pub(crate) async fn live_checkout(&self, offer: &LiveCheckout<'_>) -> Result<String, StripeError> {
        self.require_live_key()?;
        let key = offer.key()?;
        if offer.subscription {
            // Re-checked here so no caller can skip it.
            self.live_pro_terms(offer.price).await?;
        }
        let response = self
            .client
            .post(format!("{}/checkout/sessions", self.base_url))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .header("Idempotency-Key", key)
            .form(&offer.form(Utc::now())?)
            .send()
            .await?;
        offer.hosted_url(&self.handle_response(response).await?)
    }

    /// Create a live hosted Customer Portal session and return its URL.
    pub(crate) async fn live_portal(
        &self,
        customer_id: &str,
        return_url: &str,
    ) -> Result<String, StripeError> {
        self.require_live_key()?;
        if !stripe_id(customer_id, "cus_") {
            return Err(invalid("Expected a fixed Stripe customer ID"));
        }
        let response = self
            .client
            .post(format!("{}/billing_portal/sessions", self.base_url))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .form(&[("customer", customer_id), ("return_url", return_url)])
            .send()
            .await?;
        portal_url(&self.handle_response(response).await?, customer_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    const ACTION: &str = "780fa8c1-f884-41eb-95a8-424c33c2c26c";
    const USER: &str = "5bd9e87c-2176-41f0-b99f-6bed6dd3a24b";

    fn offer(subscription: bool) -> LiveCheckout<'static> {
        LiveCheckout {
            subscription,
            user: USER,
            customer: "cus_fixture",
            price: "price_pro",
            success: "https://example.test/ok",
            cancel: "https://example.test/back",
            action: ACTION,
        }
    }

    #[test]
    fn pro_requires_exact_fixed_live_price() {
        let price = json!({
            "object":"price", "id":"price_pro", "active":true, "livemode":true,
            "billing_scheme":"per_unit", "type":"recurring", "currency":"usd",
            "unit_amount":2000, "unit_amount_decimal":"2000.00",
            "recurring":{"interval":"month","interval_count":1,"usage_type":"licensed"}
        });
        assert!(check_price(&price, "price_pro").is_ok());
        for (path, value) in [
            ("/livemode", json!(false)),
            ("/id", json!("price_other")),
            ("/unit_amount_decimal", json!("2000.001")),
            ("/currency", json!("eur")),
            ("/recurring/interval_count", json!(2)),
            ("/recurring/usage_type", json!("metered")),
        ] {
            let mut bad = price.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(check_price(&bad, "price_pro").is_err(), "{path}");
        }
    }

    #[test]
    fn fixed_offers_set_only_native_effect_metadata() {
        let now: DateTime<Utc> = "2028-01-31T23:28:59Z".parse().unwrap();
        for subscription in [true, false] {
            let offer = offer(subscription);
            let form: BTreeMap<_, _> = offer.form(now).unwrap().into_iter().collect();
            assert_eq!(form["expires_at"], (now.timestamp() + 3600).to_string());
            assert_eq!(form["metadata[operator_action_id]"], ACTION);
            assert_eq!(form["metadata[user_id]"], USER);
            assert_eq!(form["customer"], offer.customer);
            assert_eq!(form["client_reference_id"], offer.user);
            assert_eq!(form["line_items[0][quantity]"], "1");
            assert_eq!(form["allow_promotion_codes"], "false");
            assert_eq!(form["adaptive_pricing[enabled]"], "false");
            let terms = &form["custom_text[submit][message]"];
            if subscription {
                assert_eq!(form["subscription_data[metadata][user_id]"], offer.user);
                assert_eq!(form["line_items[0][price]"], offer.price);
                assert!(terms.contains("2028-02-29") && terms.contains("$20.00"));
            } else {
                assert_eq!(form["metadata[credits_amount]"], "500");
                assert_eq!(form["line_items[0][price_data][unit_amount]"], "500");
                assert!(terms.contains("$5.00 once"));
            }
            for field in form.keys() {
                assert!(![
                    "trial",
                    "proration",
                    "adjustable",
                    "off_session",
                    "setup_future_usage",
                    "discounts"
                ]
                .iter()
                .any(|term| field.contains(*term)));
            }
        }
        let mut bad = offer(false);
        bad.customer = "cus_../x";
        assert!(bad.form(now).is_err());
    }

    #[test]
    fn idempotency_is_scoped_to_one_click_account_and_offer() {
        let mut pro = offer(true);
        let key = pro.key().unwrap();
        assert_eq!(pro.key().unwrap(), key);
        assert_ne!(offer(false).key().unwrap(), key);
        pro.action = USER;
        assert_ne!(pro.key().unwrap(), key);
        pro.action = "";
        assert!(pro.key().is_err());
    }

    #[test]
    fn only_release_matching_live_hosted_session() {
        let offer = offer(false);
        let url = "https://checkout.stripe.com/c/pay/cs_live_fixture";
        let session = json!({
            "object":"checkout.session", "mode":"payment", "livemode":true, "currency":"usd",
            "amount_total":500, "customer":offer.customer, "client_reference_id":offer.user, "url":url
        });
        assert_eq!(offer.hosted_url(&session).unwrap(), url);
        for (key, value) in [
            ("livemode", json!(false)),
            ("customer", json!("cus_other")),
            ("amount_total", json!(450)),
            ("url", json!("https://checkout.stripe.com.example.test/")),
        ] {
            let mut bad = session.clone();
            bad[key] = value;
            assert!(offer.hosted_url(&bad).is_err());
        }
    }

    #[test]
    fn customers_and_portals_must_be_live() {
        let customer = json!({"object":"customer","id":"cus_a","livemode":true,"metadata":{"user_id":USER}});
        assert!(check_customer(&customer, "cus_a", USER).is_ok());
        let mut unbound = customer.clone();
        unbound["metadata"] = json!({});
        assert!(check_customer(&unbound, "cus_a", USER).is_ok());
        for (key, value) in [
            ("livemode", json!(false)),
            ("deleted", json!(true)),
            ("id", json!("cus_b")),
            ("metadata", json!({"user_id": "someone-else"})),
        ] {
            let mut bad = customer.clone();
            bad[key] = value;
            assert!(check_customer(&bad, "cus_a", USER).is_err(), "{key}");
        }
        let portal = json!({"object":"billing_portal.session","livemode":true,"customer":"cus_a","url":"https://billing.stripe.com/p/session/live_x"});
        assert!(portal_url(&portal, "cus_a").is_ok());
        for (key, value) in [
            ("livemode", json!(false)),
            ("customer", json!("cus_b")),
            ("url", json!("https://billing.stripe.com.evil.test/")),
        ] {
            let mut bad = portal.clone();
            bad[key] = value;
            assert!(portal_url(&bad, "cus_a").is_err(), "{key}");
        }
    }

    #[tokio::test]
    async fn test_keys_never_reach_stripe() {
        // Unroutable base URL: any request would fail with a transport error,
        // not the configuration error asserted here.
        let client = StripeClient::new("sk_test_fixture", None)
            .unwrap()
            .with_base_url_for_tests("http://127.0.0.1:1");
        for result in [
            client.live_pro_terms("price_pro").await.map(|()| String::new()),
            client.live_customer("cus_a", USER).await.map(|()| String::new()),
            client.create_live_customer(USER).await,
            client.live_checkout(&offer(false)).await,
            client.live_portal("cus_a", "https://example.test").await,
        ] {
            assert!(matches!(result, Err(StripeError::Configuration(m)) if m.contains("live Stripe key")));
        }
    }
}
