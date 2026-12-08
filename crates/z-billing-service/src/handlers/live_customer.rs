//! Read-only live billing inspection and Stripe-hosted cancellation confirmation.
use axum::http::StatusCode;
use reqwest::{Client, Method, RequestBuilder, Url};
use serde_json::Value;
use z_billing_core::{Subscription, UserId};

use crate::state::AppState;

const API: &str = "https://api.stripe.com/v1";
// Pin the schema: current_period_end is on the subscription in this version.
const VERSION: &str = "2024-06-20";
const INVALID: StatusCode = StatusCode::BAD_GATEWAY;
const CONFLICT: StatusCode = StatusCode::CONFLICT;
const UNCONFIGURED: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

pub(super) struct CustomerState {
    pub customer_id: String,
    pub can_subscribe: bool,
    pub can_cancel: bool,
    pub summary: String,
}

fn stripe_id(value: &str, prefix: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

struct Live<'a> {
    http: Client,
    key: &'a str,
    config: String,
    run: String,
}

impl<'a> Live<'a> {
    fn new(state: &'a AppState) -> Result<Self, StatusCode> {
        let key = state
            .config
            .stripe_api_key
            .as_deref()
            .filter(|k| stripe_id(k, "sk_live_") || stripe_id(k, "rk_live_"))
            .ok_or(UNCONFIGURED)?;
        let config = std::env::var("BILLING_LIVE_PORTAL_CONFIG").map_err(|_| UNCONFIGURED)?;
        let run = std::env::var("BILLING_LIVE_RUN_ID").map_err(|_| UNCONFIGURED)?;
        if !stripe_id(&config, "bpc_") || uuid::Uuid::parse_str(&run).is_err() {
            return Err(UNCONFIGURED);
        }
        let http = Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|_| UNCONFIGURED)?;
        Ok(Self {
            http,
            key,
            config,
            run,
        })
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, format!("{API}/{path}"))
            .bearer_auth(self.key)
            .header("Stripe-Version", VERSION)
    }

    async fn lookup(
        &self,
        state: &AppState,
        id: &UserId,
        holder: &str,
    ) -> Result<(CustomerState, Option<String>), StatusCode> {
        let account = state
            .store
            .get_account(id)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .filter(|a| a.user_id == *id)
            .ok_or(StatusCode::NOT_FOUND)?;
        let customer = account
            .stripe_customer_id
            .filter(|c| stripe_id(c, "cus_"))
            .ok_or(CONFLICT)?;
        let obj = send(self.request(Method::GET, &format!("customers/{customer}"))).await?;
        verify_customer(&obj, &customer, id, holder)?;
        let cfg = send(self.request(
            Method::GET,
            &format!("billing_portal/configurations/{}", self.config),
        ))
        .await?;
        verify_config(&cfg, &self.config)?;
        let list = send(self.request(Method::GET, "subscriptions").query(&[
            ("customer", customer.as_str()),
            ("status", "all"),
            ("limit", "100"),
        ]))
        .await?;
        assess(
            &list,
            customer,
            id,
            &self.run,
            account.subscription.as_ref(),
        )
    }
}

async fn send(request: RequestBuilder) -> Result<Value, StatusCode> {
    let resp = request.send().await.map_err(|_| INVALID)?;
    if !resp.status().is_success() {
        return Err(INVALID);
    }
    resp.json().await.map_err(|_| INVALID)
}

pub(super) fn verify_customer(
    v: &Value,
    customer: &str,
    id: &UserId,
    holder: &str,
) -> Result<(), StatusCode> {
    let metadata = &v["metadata"];
    let native = metadata.get("user_id");
    let compat = metadata.get("zeroUserId");
    if v["object"] != "customer"
        || v["id"] != customer
        || v["livemode"] != true
        || !(v["deleted"].is_null() || v["deleted"] == false)
        || (native.is_none() && compat.is_none())
        || native.is_some_and(|v| v != &id.to_string())
        || compat.is_some_and(|v| v.as_str() != Some(holder))
    {
        return Err(CONFLICT);
    }
    Ok(())
}

fn verify_config(v: &Value, config: &str) -> Result<(), StatusCode> {
    let features = &v["features"];
    let cancel = &features["subscription_cancel"];
    // Fail closed on new cancellation options in the pinned schema, rather than
    // silently offering terms that differ from those shown before Checkout.
    let known_terms = cancel.as_object().is_some_and(|fields| {
        fields.iter().all(|(name, value)| match name.as_str() {
            "enabled" | "mode" | "proration_behavior" | "cancellation_reason" => true,
            "retention" | "coupon" => value.is_null(),
            _ => false,
        })
    });
    if v["object"] != "billing_portal.configuration"
        || v["id"] != config
        || v["livemode"] != true
        || v["active"] != true
        || v["is_default"] != false
        || cancel["enabled"] != true
        || cancel["mode"] != "at_period_end"
        || !known_terms
        || features["subscription_update"]["enabled"] != false
    {
        return Err(CONFLICT);
    }
    Ok(())
}

fn date(v: &Value) -> Result<String, StatusCode> {
    v.as_i64()
        .filter(|t| *t > 0)
        .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
        .map(|d| d.to_rfc3339())
        .ok_or(INVALID)
}

fn assess(
    list: &Value,
    customer: String,
    id: &UserId,
    run: &str,
    native: Option<&Subscription>,
) -> Result<(CustomerState, Option<String>), StatusCode> {
    if list["object"] != "list" || list["has_more"] != false {
        return Err(CONFLICT);
    }
    let rows = list["data"].as_array().ok_or(INVALID)?;
    let mut target = None;
    let mut can_subscribe = native.is_none();
    let details = match rows.as_slice() {
        [] => "Provider: none. Renewal: none. Cancellation: at period end if subscribed.".into(),
        [s] => {
            let sub = s["id"]
                .as_str()
                .filter(|s| stripe_id(s, "sub_"))
                .ok_or(INVALID)?;
            if s["object"] != "subscription"
                || s["livemode"] != true
                || s["customer"] != customer
                || s["metadata"]["operator_run_id"] != run
                || s["metadata"]
                    .get("user_id")
                    .is_some_and(|u| u != &id.to_string())
                || native.is_some_and(|n| n.stripe_subscription_id.as_deref() != Some(sub))
            {
                return Err(CONFLICT);
            }
            match s["status"].as_str().ok_or(INVALID)? {
                status @ ("canceled" | "incomplete_expired") => format!(
                    "Provider: {status}. Renewal: none. Cancellation: at period end if subscribed."
                ),
                status @ ("active" | "trialing" | "past_due" | "incomplete" | "unpaid"
                | "paused") => {
                    can_subscribe = false;
                    let end = date(&s["current_period_end"])?;
                    let at_end = s["cancel_at_period_end"].as_bool().ok_or(INVALID)?;
                    let schedule = match s.get("cancel_at").ok_or(INVALID)? {
                        Value::Null if at_end => end.clone(),
                        Value::Null => "not scheduled".into(),
                        t => date(t)?,
                    };
                    if matches!(status, "active" | "trialing")
                        && !at_end
                        && s["cancel_at"].is_null()
                        && s["schedule"].is_null()
                    {
                        target = Some(sub.to_owned());
                    }
                    format!("Provider: {status}. Renewal period ends: {end}. Cancellation: {schedule} (portal cancels at period end).")
                }
                _ => return Err(INVALID),
            }
        }
        _ => return Err(CONFLICT),
    };
    let native = native.map_or_else(|| "none".into(), |n| format!("{:?}", n.status));
    Ok((
        CustomerState {
            customer_id: customer,
            can_subscribe,
            can_cancel: target.is_some(),
            summary: format!("{details} Native: {native}."),
        },
        target,
    ))
}

pub(super) async fn inspect(
    state: &AppState,
    id: &UserId,
    holder: &str,
) -> Result<CustomerState, StatusCode> {
    Ok(Live::new(state)?.lookup(state, id, holder).await?.0)
}

pub(super) async fn cancel_portal(
    state: &AppState,
    id: &UserId,
    holder: &str,
    return_url: &str,
) -> Result<String, StatusCode> {
    let back = Url::parse(return_url).map_err(|_| StatusCode::BAD_REQUEST)?;
    if back.scheme() != "https"
        || back.host().is_none()
        || !back.username().is_empty()
        || back.password().is_some()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let live = Live::new(state)?;
    let (customer, target) = live.lookup(state, id, holder).await?;
    let sub = target.ok_or(CONFLICT)?;
    let session = send(
        live.request(Method::POST, "billing_portal/sessions")
            .form(&[
                ("customer", customer.customer_id.as_str()),
                ("configuration", live.config.as_str()),
                ("return_url", return_url),
                ("flow_data[type]", "subscription_cancel"),
                ("flow_data[subscription_cancel][subscription]", sub.as_str()),
                ("flow_data[after_completion][type]", "redirect"),
                (
                    "flow_data[after_completion][redirect][return_url]",
                    return_url,
                ),
            ]),
    )
    .await?;
    session_url(&session, &customer.customer_id, &live.config, &sub)
}

fn session_url(v: &Value, customer: &str, config: &str, sub: &str) -> Result<String, StatusCode> {
    let flow = &v["flow"];
    if v["object"] != "billing_portal.session"
        || v["livemode"] != true
        || v["customer"] != customer
        || v["configuration"] != config
        || flow["type"] != "subscription_cancel"
        || flow["subscription_cancel"]["subscription"] != sub
        || !flow["subscription_cancel"]["retention"].is_null()
    {
        return Err(INVALID);
    }
    let url = Url::parse(v["url"].as_str().ok_or(INVALID)?).map_err(|_| INVALID)?;
    if url.origin().ascii_serialization() != "https://billing.stripe.com"
        || !url.username().is_empty()
        || url.password().is_some()
        || !url.path().starts_with("/p/session/")
    {
        return Err(INVALID);
    }
    Ok(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CUSTOMER: &str = "cus_owned";
    const CONFIG: &str = "bpc_cancel";
    const RUN: &str = "c335d4f4-e316-4c09-95de-5294666085f4";

    #[test]
    fn customer_requires_exact_metadata_and_live_link() {
        let id = UserId::generate();
        let mut v = json!({"object":"customer", "id": CUSTOMER, "livemode":true, "metadata":{"user_id":id}});
        assert!(verify_customer(&v, CUSTOMER, &id, "holder").is_ok());
        assert!(verify_customer(&v, "cus_other", &id, "holder").is_err());
        for (metadata, valid) in [
            (json!({"zeroUserId":"holder"}), true),
            (json!({"user_id":id,"zeroUserId":"holder"}), true),
            (json!({"user_id":"other","zeroUserId":"holder"}), false),
            (json!({"user_id":id,"zeroUserId":"other"}), false),
            (json!({"user_id":null,"zeroUserId":"holder"}), false),
            (json!({}), false),
        ] {
            v["metadata"] = metadata;
            assert_eq!(verify_customer(&v, CUSTOMER, &id, "holder").is_ok(), valid);
        }
        v["metadata"]["user_id"] = json!(format!(" {id}"));
        assert!(verify_customer(&v, CUSTOMER, &id, "holder").is_err());
        v["metadata"]["user_id"] = json!(id);
        v["livemode"] = json!(false);
        assert!(verify_customer(&v, CUSTOMER, &id, "holder").is_err());
    }

    #[test]
    fn configuration_fails_closed_before_checkout() {
        let good = json!({"object":"billing_portal.configuration", "id":CONFIG, "active":true, "livemode":true, "is_default":false, "features":{"subscription_cancel":{"enabled":true,"mode":"at_period_end","retention":null,"coupon":null},"subscription_update":{"enabled":false}}});
        assert!(verify_config(&good, CONFIG).is_ok());
        for (path, value) in [
            ("/id", json!("bpc_other")),
            ("/active", json!(false)),
            ("/livemode", json!(false)),
            ("/is_default", json!(true)),
            ("/features/subscription_update/enabled", json!(true)),
            ("/features/subscription_cancel/mode", json!("immediately")),
            (
                "/features/subscription_cancel/retention",
                json!({"type":"coupon_offer"}),
            ),
            ("/features/subscription_cancel/coupon", json!("coupon_1")),
        ] {
            let mut cfg = good.clone();
            *cfg.pointer_mut(path).unwrap() = value;
            assert!(verify_config(&cfg, CONFIG).is_err(), "{path}");
        }
    }

    #[test]
    fn requires_a_complete_unambiguous_scoped_subscription_list() {
        let id = UserId::generate();
        let check = |v: &Value| assess(v, CUSTOMER.into(), &id, RUN, None);
        let mut list = json!({"object":"list", "has_more":false, "data":[]});
        assert!(check(&list).unwrap().0.can_subscribe);
        list["has_more"] = json!(true);
        assert!(check(&list).is_err());
        list["has_more"] = json!(false);
        let sub = json!({"object":"subscription", "id":"sub_owned", "customer": CUSTOMER, "livemode":true, "metadata":{"operator_run_id":RUN}, "status":"active", "cancel_at":null, "cancel_at_period_end":false,"current_period_end":1_800_000_000});
        list["data"] = json!([sub]);
        let (state, target) = check(&list).unwrap();
        assert!(!state.can_subscribe && state.can_cancel);
        assert_eq!(target.as_deref(), Some("sub_owned"));
        list["data"][0]["cancel_at_period_end"] = json!(true);
        let (state, target) = check(&list).unwrap();
        assert!(!state.can_subscribe && target.is_none());
        assert!(state.summary.contains("Cancellation: 2027-"));
        for status in ["trialing", "past_due", "unpaid", "paused", "incomplete"] {
            list["data"][0]["status"] = json!(status);
            assert!(!check(&list).unwrap().0.can_subscribe);
        }
        list["data"][0]["status"] = json!("<unknown>");
        assert!(check(&list).is_err());
        list["data"] = json!([sub, sub]);
        assert!(check(&list).is_err());
        for (path, value) in [
            ("/customer", json!("cus_other")),
            ("/livemode", json!(false)),
            ("/metadata/operator_run_id", json!("another")),
        ] {
            let mut other = sub.clone();
            *other.pointer_mut(path).unwrap() = value;
            list["data"] = json!([other]);
            assert!(check(&list).is_err());
        }
    }

    #[test]
    fn only_returns_matching_hosted_confirmation_session() {
        let mut session = json!({"object":"billing_portal.session", "customer":CUSTOMER,"configuration":CONFIG,"livemode":true, "flow":{"type":"subscription_cancel","subscription_cancel":{"subscription":"sub_owned"}}, "url":"https://billing.stripe.com/p/session/fixture"});
        let check = |v: &Value| session_url(v, CUSTOMER, CONFIG, "sub_owned");
        assert!(check(&session).is_ok());
        session["flow"]["subscription_cancel"]["subscription"] = json!("sub_other");
        assert!(check(&session).is_err());
        session["flow"]["subscription_cancel"]["subscription"] = json!("sub_owned");
        for url in [
            "http://billing.stripe.com/p/session/fixture",
            "https://billing.stripe.com.example/p/session/fixture",
            "https://example@billing.stripe.com/p/session/fixture",
        ] {
            session["url"] = json!(url);
            assert!(check(&session).is_err());
        }
    }
}
