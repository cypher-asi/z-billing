//! Fixed offers for supervised live Checkout. No inline or background charges.
use super::{StripeClient, StripeError};
use chrono::{DateTime, Months, Utc};
use serde_json::Value;
use uuid::Uuid;

fn invalid(message: &str) -> StripeError {
    StripeError::Configuration(message.into())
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
        && price["unit_amount"].as_i64() == Some(2000)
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

struct Offer<'a> {
    subscription: bool,
    user: &'a str,
    customer: &'a str,
    price: &'a str,
    success: &'a str,
    cancel: &'a str,
    renewal: &'a str,
}

impl Offer<'_> {
    fn mode(&self) -> &'static str {
        if self.subscription {
            "subscription"
        } else {
            "payment"
        }
    }

    fn key(&self, run: &str) -> Result<String, StripeError> {
        let user = Uuid::parse_str(self.user).map_err(|_| invalid("Invalid native user ID"))?;
        let run =
            Uuid::parse_str(run).map_err(|_| invalid("BILLING_LIVE_RUN_ID must be a UUID"))?;
        Ok(format!("live-checkout:{run}:{user}:{}", self.mode()))
    }

    fn form(
        &self,
        run: &str,
        now: DateTime<Utc>,
        expires_at: DateTime<Utc>,
    ) -> Result<Vec<(&'static str, String)>, StripeError> {
        if !self.customer.strip_prefix("cus_").is_some_and(|id| {
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        }) {
            return Err(invalid("Expected a fixed Stripe customer ID"));
        }
        if expires_at - now < chrono::Duration::minutes(31) {
            return Err(invalid("Live Checkout window is closing"));
        }
        let mut fields = vec![
            ("expires_at", expires_at.timestamp().to_string()),
            ("mode", self.mode().into()),
            ("ui_mode", "hosted".into()),
            ("currency", "usd".into()),
            ("customer", self.customer.into()),
            ("client_reference_id", self.user.into()),
            ("metadata[operator_run_id]", run.into()),
            ("metadata[user_id]", self.user.into()),
            ("success_url", self.success.into()),
            ("cancel_url", self.cancel.into()),
            ("payment_method_types[0]", "card".into()),
            ("adaptive_pricing[enabled]", "false".into()),
            ("allow_promotion_codes", "false".into()),
            ("line_items[0][quantity]", "1".into()),
        ];
        let terms = if self.subscription {
            // Default anchor is payment at Checkout, with no trial or partial first period.
            // Recheck the caller's date in case UTC midnight passed during price lookup.
            let day = now.date_naive();
            let next = day
                .checked_add_months(Months::new(1))
                .ok_or_else(|| invalid("Invalid renewal date"))?;
            if next.to_string() != self.renewal {
                return Err(invalid("Renewal date does not match Checkout day"));
            }
            fields.extend([
                ("subscription_data[metadata][operator_run_id]", run.into()),
                ("line_items[0][price]", self.price.into()),
                ("subscription_data[metadata][user_id]", self.user.into()),
            ]);
            format!("Pro: USD $20.00 today. Renews on {} (UTC) at USD $20.00 and monthly thereafter until canceled.", self.renewal)
        } else {
            // The native ledger settles checkout.session.completed, not the PaymentIntent.
            fields.extend([
                ("metadata[credits_amount]", "500".into()),
                ("line_items[0][price_data][currency]", "usd".into()),
                ("line_items[0][price_data][unit_amount]", "500".into()),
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
            || session["amount_total"].as_i64() != Some(if self.subscription { 2000 } else { 500 })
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

impl StripeClient {
    fn require_live_key(&self) -> Result<(), StripeError> {
        if self.api_key.starts_with("sk_live_") || self.api_key.starts_with("rk_live_") {
            Ok(())
        } else {
            Err(invalid("Live Checkout requires a live Stripe key"))
        }
    }

    pub(crate) async fn live_pro_terms(&self, price_id: &str) -> Result<(), StripeError> {
        self.require_live_key()?;
        check_price(&self.get_price(price_id).await?, price_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn live_hosted(
        &self,
        subscription: bool,
        user_id: &str,
        customer_id: &str,
        price_id: &str,
        return_url: &str,
        cancel_url: &str,
        renewal_date: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<String, StripeError> {
        self.require_live_key()?;
        let offer = Offer {
            subscription,
            user: user_id,
            customer: customer_id,
            price: price_id,
            success: return_url,
            cancel: cancel_url,
            renewal: renewal_date,
        };
        let run = std::env::var("BILLING_LIVE_RUN_ID")
            .map_err(|_| invalid("Missing BILLING_LIVE_RUN_ID"))?;
        let key = offer.key(&run)?;
        if subscription {
            self.live_pro_terms(price_id).await?;
        }
        let response = self
            .client
            .post(format!("{}/checkout/sessions", Self::BASE_URL))
            .basic_auth(&self.api_key, Option::<&str>::None)
            .header("Idempotency-Key", key)
            .form(&offer.form(&run, Utc::now(), expires_at)?)
            .send()
            .await?;
        offer.hosted_url(&self.handle_response(response).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    const RUN: &str = "780fa8c1-f884-41eb-95a8-424c33c2c26c";
    fn offer(subscription: bool) -> Offer<'static> {
        Offer {
            subscription,
            user: "5bd9e87c-2176-41f0-b99f-6bed6dd3a24b",
            customer: "cus_fixture",
            price: "price_pro",
            success: "https://example.test/ok",
            cancel: "https://example.test/back",
            renewal: "2028-02-29",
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
        let now = "2028-01-31T23:28:59Z".parse().unwrap();
        for subscription in [true, false] {
            let offer = offer(subscription);
            let expires_at = "2028-01-31T23:59:59Z".parse().unwrap();
            let fields = offer.form(RUN, now, expires_at).unwrap();
            assert_eq!(
                fields,
                offer
                    .form(RUN, now - chrono::Duration::seconds(1), expires_at)
                    .unwrap()
            );
            assert!(offer
                .form(RUN, now + chrono::Duration::milliseconds(1), expires_at)
                .is_err());
            let form: BTreeMap<_, _> = fields.into_iter().collect();
            assert_eq!(form["expires_at"], expires_at.timestamp().to_string());
            assert_eq!(form["metadata[operator_run_id]"], RUN);
            assert_eq!(form["customer"], offer.customer);
            assert_eq!(form["client_reference_id"], offer.user);
            assert_eq!(form["line_items[0][quantity]"], "1");
            assert_eq!(form["allow_promotion_codes"], "false");
            assert_eq!(form["adaptive_pricing[enabled]"], "false");
            let terms = &form["custom_text[submit][message]"];
            if subscription {
                assert_eq!(form["subscription_data[metadata][user_id]"], offer.user);
                assert_eq!(form["line_items[0][price]"], offer.price);
                assert!(terms.contains(offer.renewal) && terms.contains("$20.00"));
                assert_eq!(form["subscription_data[metadata][operator_run_id]"], RUN);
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
    }

    #[test]
    fn retries_are_scoped_to_native_user_offer_and_supervised_run() {
        let mut pro = offer(true);
        let key = pro.key(RUN).unwrap();
        assert_eq!(pro.key(RUN).unwrap(), key);
        assert!(pro.key("").is_err());
        assert_ne!(offer(false).key(RUN).unwrap(), key);
        assert_ne!(pro.key(pro.user).unwrap(), key);
        pro.user = RUN;
        assert_ne!(pro.key(RUN).unwrap(), key);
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
}
