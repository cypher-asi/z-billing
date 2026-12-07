//! Execute a durably claimed occurrence once. In particular, never replay a
//! webhook just because its response was lost (it may already have minted).
use super::{Job, Outcome};
use crate::{compat::CompatError, state::AppState};
use axum::http::StatusCode;
use reqwest::{Client, RequestBuilder, Url};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::json;
use std::{env, time::Duration};

pub(super) struct Provider {
    client: Client,
    wild: Option<Url>,
    fulfill: Option<Url>,
    calculate: Option<Url>,
    stripe: Url,
    secret: Option<String>,
    key: Option<String>,
}

fn configuration_error() -> CompatError {
    CompatError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "PROVIDER_UNAVAILABLE",
        "Invalid autobuy provider configuration",
    )
}

fn endpoint(value: &str) -> Result<Url, CompatError> {
    let url = Url::parse(value).map_err(|_| configuration_error())?;
    let host = url.host_str().ok_or_else(configuration_error)?;
    let local = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !(url.scheme() == "https" || local && url.scheme() == "http")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(configuration_error());
    }
    Ok(url)
}

fn failure(code: &'static str, message: &'static str) -> Outcome {
    Outcome {
        status: "failed",
        hard_failure: true,
        error_code: Some(code.into()),
        error_message: Some(message.into()),
        ..Outcome::default()
    }
}
fn reconcile(message: &'static str) -> Outcome {
    failure("RECONCILIATION_REQUIRED", message)
}
fn skip(code: &'static str) -> Outcome {
    Outcome {
        status: "skipped",
        hard_failure: false,
        error_code: Some(code.into()),
        error_message: Some("Purchase skipped".into()),
        ..Outcome::default()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Calculation {
    success: bool,
    packs_count: Option<i32>,
    charge_amount_cents: Option<i64>,
    wild_price_usd: Option<serde_json::Number>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Purchase {
    wild_spent: Option<serde_json::Number>,
    success: bool,
    packs_purchased: Option<i32>,
    blockchain_tx_hash: Option<String>,
    #[serde(default)]
    skip: bool,
    #[serde(default)]
    refund_required: bool,
}
#[derive(Deserialize)]
struct Intent {
    id: String,
    status: String,
    amount: i64,
    currency: String,
    amount_received: i64,
}
#[derive(Deserialize)]
struct Refund {
    id: String,
    status: String,
    amount: i64,
    currency: String,
    payment_intent: String,
}
fn object_id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|s| {
        !s.is_empty() && s.len() <= 250 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    }) && !value.contains("_secret_")
}

async fn response<T: DeserializeOwned>(request: RequestBuilder) -> Option<T> {
    let result = request.send().await.ok()?;
    if !result.status().is_success() {
        return None;
    }
    result.json().await.ok()
}

impl Provider {
    pub(super) fn configured(state: &AppState) -> Result<Self, CompatError> {
        let setting = |name| match env::var(name) {
            Ok(s) if !s.is_empty() => Ok(Some(s)),
            Ok(_) | Err(env::VarError::NotPresent) => Ok(None),
            Err(_) => Err(configuration_error()),
        };
        Self::new(
            setting("WILDER_PACKS_WILD_EXECUTE_WEBHOOK_URL")?.as_deref(),
            setting("WILDER_PACKS_FULFILLMENT_WEBHOOK_URL")?.as_deref(),
            "https://api.stripe.com/v1/",
            setting("WILDER_PACKS_FULFILLMENT_WEBHOOK_SECRET")?,
            state.config.stripe_api_key.clone(),
        )
    }

    fn new(
        wild: Option<&str>,
        fulfill: Option<&str>,
        stripe: &str,
        secret: Option<String>,
        key: Option<String>,
    ) -> Result<Self, CompatError> {
        let fulfill = fulfill.map(endpoint).transpose()?;
        let calculate = fulfill
            .as_ref()
            .map(|url| {
                let prefix = url
                    .path()
                    .strip_suffix("/api/autobuy-fulfillment")
                    .ok_or_else(configuration_error)?;
                let mut url = url.clone();
                url.set_path(&format!("{prefix}/api/calculate-autobuy-charge"));
                Ok::<_, CompatError>(url)
            })
            .transpose()?;
        Ok(Self {
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .timeout(Duration::from_secs(120))
                .build()
                .map_err(|_| configuration_error())?,
            wild: wild.map(endpoint).transpose()?,
            fulfill,
            calculate,
            stripe: endpoint(stripe)?,
            secret,
            key,
        })
    }

    fn webhook(&self, url: &Url) -> RequestBuilder {
        let req = self.client.post(url.clone());
        if let Some(secret) = &self.secret {
            req.header("X-Webhook-Secret", secret)
        } else {
            req
        }
    }

    pub(super) async fn execute(&self, job: &Job) -> Outcome {
        if job.idempotency_key.is_empty() {
            return failure("INVALID_JOB", "Missing occurrence key");
        }
        match job.payment_type.as_str() {
            "wild" => self.wild(job).await,
            "card" => self.card(job, &job.frequency).await,
            _ => failure("INVALID_JOB", "Unknown payment type"),
        }
    }

    async fn wild(&self, job: &Job) -> Outcome {
        let Some(url) = &self.wild else {
            return failure("PROVIDER_UNAVAILABLE", "WILD endpoint not configured");
        };
        let count = job.packs_per_period.unwrap_or(1);
        if count <= 0 || job.zero_user_id.is_empty() {
            return failure("INVALID_JOB", "Invalid WILD purchase details");
        }
        let req = self.webhook(url).header("Idempotency-Key", &job.idempotency_key).json(&json!({"autobuyId": job.id, "walletAddress":job.wallet_address, "userId":job.zero_user_id, "packsCount":count}));
        let mut outcome = match response::<Purchase>(req).await {
            Some(p)
                if p.success
                    && p.packs_purchased == Some(count)
                    && !p.skip
                    && !p.refund_required =>
            {
                Outcome {
                    status: "success",
                    packs_purchased: p.packs_purchased,
                    amount_charged_cents: Some(0),
                    wild_price_usd: Some("0".into()),
                    wild_spent: p.wild_spent.map(|n| n.to_string()),
                    blockchain_tx_hash: p.blockchain_tx_hash,
                    ..Outcome::default()
                }
            }
            Some(p) if !p.success && p.packs_purchased.unwrap_or(0) == 0 && !p.refund_required => {
                if p.skip {
                    skip("SKIPPED")
                } else {
                    failure("WILD_EXECUTE_FAILED", "WILD purchase failed")
                }
            }
            _ => reconcile("Verify WILD purchase before resuming"),
        };
        outcome.packs_requested = Some(count);
        outcome
    }

    async fn card(&self, job: &Job, frequency: &str) -> Outcome {
        let label = match frequency {
            "daily" => "Daily",
            "weekly" => "Weekly",
            "monthly" => "Monthly",
            _ => return failure("INVALID_JOB", "Unknown plan frequency"),
        };
        let (Some(calc), Some(fulfill), Some(key)) = (
            &self.calculate,
            &self.fulfill,
            self.key.as_deref().filter(|s| !s.is_empty()),
        ) else {
            return failure("PROVIDER_UNAVAILABLE", "Card provider not configured");
        };
        let Some(customer) = job.stripe_customer_id.as_deref().filter(|s| !s.is_empty()) else {
            return failure("NO_STRIPE_CUSTOMER", "Missing Stripe customer");
        };
        let Some(method) = job.payment_method_id.as_deref().filter(|s| !s.is_empty()) else {
            return failure("NO_PAYMENT_METHOD", "Missing payment method");
        };
        let Some(budget) = job.budget_usd_cents.filter(|b| *b > 0) else {
            return failure("NO_BUDGET", "Missing positive budget");
        };
        let req = self
            .webhook(calc)
            .timeout(Duration::from_secs(30))
            .json(&json!({"budgetCents":budget,"walletAddress":job.wallet_address}));
        let Some(quote) = response::<Calculation>(req).await else {
            return failure("CALCULATE_CHARGE_FAILED", "Price calculation unavailable");
        };
        let price = quote.wild_price_usd.map(|n| n.to_string());
        if !quote.success {
            return Outcome {
                wild_price_usd: price,
                ..skip("NO_AVAILABILITY")
            };
        }
        let (Some(count), Some(cents)) = (
            quote.packs_count.filter(|n| *n > 0),
            quote.charge_amount_cents.filter(|n| *n > 0 && *n <= budget),
        ) else {
            return failure("INVALID_QUOTE", "Invalid quantity or charge amount");
        };
        let count_s = count.to_string();
        let amount = cents.to_string();
        let id = job.id.to_string();
        let description = format!("Wilder Packs Autobuy - {label}");
        let mut form = vec![
            ("amount", amount.as_str()),
            ("currency", "usd"),
            ("customer", customer),
            ("payment_method", method),
            ("off_session", "true"),
            ("confirm", "true"),
            ("description", &description),
            ("metadata[autobuyId]", &id),
            ("metadata[walletAddress]", &job.wallet_address),
            ("metadata[type]", "wilder_packs_autobuy"),
            ("metadata[packsCount]", &count_s),
        ];
        if let Some(email) = job.email.as_deref().filter(|s| !s.is_empty()) {
            form.push(("receipt_email", email));
        }
        let req = self
            .client
            .post(
                self.stripe
                    .join("payment_intents")
                    .expect("fixed Stripe path"),
            )
            .bearer_auth(key)
            .header("Stripe-Version", crate::compat::STRIPE_VERSION)
            .header("Idempotency-Key", &job.idempotency_key)
            .form(&form);
        let intent = match req.send().await {
            Ok(r) if r.status() == StatusCode::PAYMENT_REQUIRED => {
                let error = r.json::<serde_json::Value>().await.ok();
                if error
                    .as_ref()
                    .and_then(|v| v.pointer("/error/type"))
                    .and_then(|v| v.as_str())
                    == Some("card_error")
                {
                    return failure("PAYMENT_FAILED", "Card payment declined");
                }
                None
            }
            Ok(r) if r.status().is_success() => r.json::<Intent>().await.ok(),
            _ => None,
        };
        let Some(pi) = intent.filter(|p| object_id(&p.id, "pi_")) else {
            return reconcile("Verify payment intent before resuming");
        };
        if pi.status != "succeeded"
            || pi.amount != cents
            || pi.amount_received != cents
            || pi.currency != "usd"
        {
            return Outcome {
                stripe_payment_intent_id: Some(pi.id),
                ..reconcile("Verify payment status and amount before resuming")
            };
        }
        let req = self.webhook(fulfill).header("Idempotency-Key", &job.idempotency_key).json(&json!({"autobuyId":job.id,"walletAddress":job.wallet_address,"packsCount":count,"paymentIntentId":pi.id,"chargeAmountCents":cents}));
        let mut result = match response::<Purchase>(req).await {
            Some(p)
                if p.success
                    && !p.refund_required
                    && !p.skip
                    && p.packs_purchased == Some(count) =>
            {
                Outcome {
                    status: "success",
                    packs_purchased: p.packs_purchased,
                    blockchain_tx_hash: p.blockchain_tx_hash,
                    ..Outcome::default()
                }
            }
            Some(p)
                if !p.success
                    && p.refund_required
                    && !p.skip
                    && p.packs_purchased.unwrap_or(0) == 0 =>
            {
                self.refund(&pi, key).await
            }
            _ => reconcile("Payment received; verify fulfillment before resuming"),
        };
        result.stripe_payment_intent_id = Some(pi.id);
        result.amount_charged_cents = Some(cents);
        result.packs_requested = Some(count);
        result.wild_price_usd = Some(price.unwrap_or_else(|| "0".into()));
        result
    }

    async fn refund(&self, pi: &Intent, key: &str) -> Outcome {
        let req = self
            .client
            .post(self.stripe.join("refunds").expect("fixed Stripe path"))
            .bearer_auth(key)
            .header("Stripe-Version", crate::compat::STRIPE_VERSION)
            .header("Idempotency-Key", format!("autobuy-refund-{}", pi.id))
            .form(&[("payment_intent", &pi.id)]);
        match response::<Refund>(req).await {
            Some(r)
                if object_id(&r.id, "re_")
                    && r.status == "succeeded"
                    && r.payment_intent == pi.id
                    && r.amount == pi.amount
                    && r.currency == pi.currency =>
            {
                failure("FULFILLMENT_FAILED", "Fulfillment failed; payment refunded")
            }
            _ => reconcile("Fulfillment failed; verify refund before resuming"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use wiremock::{
        matchers::{body_json, body_string, header, method, path},
        Mock, MockServer, Request, ResponseTemplate,
    };

    async fn fixture() -> (MockServer, Provider, Job) {
        let server = MockServer::start().await;
        let root = server.uri();
        let provider = Provider::new(
            Some(&format!("{root}/wild")),
            Some(&format!("{root}/api/autobuy-fulfillment")),
            &format!("{root}/v1/"),
            Some("test-webhook".into()),
            Some("test-key".into()),
        )
        .unwrap();
        let job = Job {
            id: uuid::Uuid::nil(),
            zero_user_id: "owner".into(),
            wallet_address: "wallet".into(),
            payment_type: "card".into(),
            frequency: "weekly".into(),
            stripe_customer_id: Some("cus_test".into()),
            payment_method_id: Some("pm_test".into()),
            email: Some("test@example.invalid".into()),
            packs_per_period: None,
            budget_usd_cents: Some(500),
            next_run_at: chrono::Utc::now(),
            idempotency_key: "test-occurrence".into(),
        };
        (server, provider, job)
    }
    async fn quote(server: &MockServer, reply: Value) {
        Mock::given(method("POST"))
            .and(path("/api/calculate-autobuy-charge"))
            .and(header("X-Webhook-Secret", "test-webhook"))
            .and(body_json(
                json!({"budgetCents":500,"walletAddress":"wallet"}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(reply))
            .expect(1)
            .mount(server)
            .await;
    }
    fn valid_quote() -> Value {
        json!({"success":true,"packsCount":2,"chargeAmountCents":499,"wildPriceUsd":0.11})
    }
    fn paid() -> Value {
        json!({"id":"pi_test","status":"succeeded","amount":499,"amount_received":499,"currency":"usd"})
    }
    async fn charge(server: &MockServer, job: &Job, status: u16, reply: Value) {
        let id = job.id.to_string();
        Mock::given(method("POST"))
            .and(path("/v1/payment_intents"))
            .and(header("Authorization", "Bearer test-key"))
            .and(header("Idempotency-Key", "test-occurrence"))
            .and(move |r: &Request| {
                let Ok(body) = std::str::from_utf8(&r.body) else {
                    return false;
                };
                // Decode as application/x-www-form-urlencoded without assuming order.
                let Ok(url) = Url::parse(&format!("https://example.invalid/?{body}")) else {
                    return false;
                };
                let fields = [
                    ("amount", "499"),
                    ("currency", "usd"),
                    ("customer", "cus_test"),
                    ("payment_method", "pm_test"),
                    ("confirm", "true"),
                    ("off_session", "true"),
                    ("description", "Wilder Packs Autobuy - Weekly"),
                    ("receipt_email", "test@example.invalid"),
                    ("metadata[type]", "wilder_packs_autobuy"),
                    ("metadata[packsCount]", "2"),
                    ("metadata[autobuyId]", id.as_str()),
                    ("metadata[walletAddress]", "wallet"),
                ];
                fields.len() == url.query_pairs().count()
                    && fields
                        .iter()
                        .all(|(k, v)| url.query_pairs().any(|(a, b)| a == *k && b == *v))
            })
            .respond_with(ResponseTemplate::new(status).set_body_json(reply))
            .expect(1)
            .mount(server)
            .await;
    }
    async fn fulfill(server: &MockServer, job: &Job, reply: ResponseTemplate) {
        Mock::given(method("POST")).and(path("/api/autobuy-fulfillment")).and(header("Idempotency-Key","test-occurrence")).and(header("X-Webhook-Secret","test-webhook")).and(body_json(json!({"autobuyId":job.id,"walletAddress":"wallet","packsCount":2,"paymentIntentId":"pi_test","chargeAmountCents":499}))).respond_with(reply).expect(1).mount(server).await;
    }

    #[tokio::test]
    async fn card_purchase_uses_exact_quote_and_payloads() {
        let (s, p, j) = fixture().await;
        quote(&s, valid_quote()).await;
        charge(&s, &j, 200, paid()).await;
        fulfill(
            &s,
            &j,
            ResponseTemplate::new(200).set_body_json(
                json!({"success":true,"packsPurchased":2,"blockchainTxHash":"hash"}),
            ),
        )
        .await;
        let out = p.execute(&j).await;
        assert_eq!(
            (
                out.status,
                out.packs_purchased,
                out.amount_charged_cents,
                out.wild_price_usd.as_deref()
            ),
            ("success", Some(2), Some(499), Some("0.11"))
        );
        assert_eq!(s.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn decline_is_terminal_without_fulfillment_or_provider_text() {
        let (s, p, j) = fixture().await;
        quote(&s, valid_quote()).await;
        charge(
            &s,
            &j,
            402,
            json!({"error":{"type":"card_error","message":"private-detail"}}),
        )
        .await;
        let out = p.execute(&j).await;
        assert_eq!(out.error_code.as_deref(), Some("PAYMENT_FAILED"));
        assert!(out.hard_failure);
        assert!(!format!("{out:?}").contains("private-detail"));
        assert_eq!(s.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn wild_purchase_and_soft_skip_use_one_webhook_only() {
        for success in [true, false] {
            let (s, p, mut j) = fixture().await;
            j.payment_type = "wild".into();
            j.packs_per_period = Some(3);
            let reply = if success {
                json!({"success":true,"packsPurchased":3})
            } else {
                json!({"success":false,"skip":true,"errorMessage":"private-detail"})
            };
            Mock::given(method("POST")).and(path("/wild")).and(header("Idempotency-Key","test-occurrence")).and(header("X-Webhook-Secret","test-webhook")).and(body_json(json!({"autobuyId":j.id,"walletAddress":"wallet","userId":"owner","packsCount":3}))).respond_with(ResponseTemplate::new(200).set_body_json(reply)).expect(1).mount(&s).await;
            let out = p.execute(&j).await;
            assert_eq!(out.status, if success { "success" } else { "skipped" });
            assert!(!out.hard_failure);
            assert_eq!(s.received_requests().await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn unavailable_or_invalid_quote_never_charges() {
        for (cents, count, success, expected) in [
            (500, 1, false, "skipped"),
            (501, 1, true, "failed"),
            (0, 1, true, "failed"),
            (500, -1, true, "failed"),
        ] {
            let (s, p, j) = fixture().await;
            quote(
                &s,
                json!({"success":success,"chargeAmountCents":cents,"packsCount":count}),
            )
            .await;
            assert_eq!(p.execute(&j).await.status, expected);
            assert_eq!(s.received_requests().await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn explicit_refund_is_idempotent_and_must_be_verified() {
        for (status, refund_status, amount, verified) in [
            (200, "succeeded", 499, true),
            (500, "failed", 499, false),
            (200, "pending", 499, false),
            (200, "succeeded", 100, false),
        ] {
            let (s, p, j) = fixture().await;
            quote(&s, valid_quote()).await;
            charge(&s, &j, 200, paid()).await;
            fulfill(
                &s,
                &j,
                ResponseTemplate::new(200)
                    .set_body_json(json!({"success":false,"refundRequired":true})),
            )
            .await;
            Mock::given(method("POST")).and(path("/v1/refunds")).and(header("Idempotency-Key","autobuy-refund-pi_test")).and(header("Authorization","Bearer test-key")).and(body_string("payment_intent=pi_test")).respond_with(ResponseTemplate::new(status).set_body_json(json!({"id":"re_test","status":refund_status,"currency":"usd","payment_intent":"pi_test","amount":amount}))).expect(1).mount(&s).await;
            let out = p.execute(&j).await;
            assert_eq!(
                out.error_message.unwrap().contains("payment refunded"),
                verified
            );
            assert!(out.hard_failure);
            assert_eq!(out.stripe_payment_intent_id.as_deref(), Some("pi_test"));
            if !verified {
                assert_eq!(out.error_code.as_deref(), Some("RECONCILIATION_REQUIRED"));
            }
            assert_eq!(s.received_requests().await.unwrap().len(), 4);
        }
    }

    #[tokio::test]
    async fn unverified_charge_or_ambiguous_mint_requires_reconciliation() {
        for field in ["amount", "amount_received", "currency", "status", "mint"] {
            let (s, p, j) = fixture().await;
            quote(&s, valid_quote()).await;
            let mut pi = paid();
            match field {
                "amount" | "amount_received" => pi[field] = json!(500),
                "currency" => pi[field] = json!("eur"),
                "status" => pi[field] = json!("processing"),
                _ => {
                    fulfill(
                        &s,
                        &j,
                        ResponseTemplate::new(307)
                            .insert_header("Location", format!("{}/untrusted", s.uri()).as_str()),
                    )
                    .await
                }
            };
            charge(&s, &j, 200, pi).await;
            let out = p.execute(&j).await;
            assert_eq!(out.error_code.as_deref(), Some("RECONCILIATION_REQUIRED"));
            assert!(out.hard_failure);
            assert_eq!(
                s.received_requests().await.unwrap().len(),
                if field == "mint" { 3 } else { 2 }
            );
        }
    }

    #[test]
    fn endpoints_reject_plaintext_and_embedded_credentials() {
        for bad in [
            "http://outside.invalid/hook",
            "https://user:pass@example.invalid/hook",
            "http://127.0.0.1.example.invalid",
            "https://example.invalid/?token=test",
        ] {
            assert!(endpoint(bad).is_err());
        }
        assert!(endpoint("http://[::1]:8080/test").is_ok());
    }
}
