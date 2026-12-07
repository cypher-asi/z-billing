//! One Stripe page for the internal subscription-payments report.

use serde::{Deserialize, Deserializer, Serialize};
use std::{collections::HashMap, num::NonZeroU64};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReportQuery {
    start_ts: NonZeroU64,
    end_ts: NonZeroU64,
    starting_after: Option<String>,
    #[serde(default = "default_limit", deserialize_with = "page_limit")]
    limit: u8,
}

const fn default_limit() -> u8 {
    100
}

fn page_limit<'de, D: Deserializer<'de>>(input: D) -> Result<u8, D::Error> {
    let n = u8::deserialize(input)?;
    if (1..=100).contains(&n) {
        Ok(n)
    } else {
        Err(serde::de::Error::custom("limit must be between 1 and 100"))
    }
}

#[derive(Deserialize)]
pub(crate) struct EventPage {
    has_more: bool,
    data: Vec<Event>,
}

#[derive(Deserialize)]
struct Event {
    id: String,
    data: EventData,
}
#[derive(Deserialize)]
struct EventData {
    object: Invoice,
}
#[derive(Deserialize)]
struct Invoice {
    billing_reason: Option<String>,
    customer: Option<String>,
    amount_paid: u64,
}

impl EventPage {
    /// Customers to resolve before transforming this page. The caller owns the lookup.
    pub(crate) fn customer_ids(&self) -> impl Iterator<Item = &str> {
        self.data
            .iter()
            .filter_map(|event| event.data.object.customer.as_deref())
    }
}

/// Fetch exactly one page. Supply an authenticated GET builder for the trusted Stripe origin.
pub(crate) async fn fetch_page(
    stripe_origin: &str,
    get: impl FnOnce(String) -> reqwest::RequestBuilder,
    query: &ReportQuery,
) -> Result<EventPage, reqwest::Error> {
    let mut request = get(format!("{}/v1/events", stripe_origin.trim_end_matches('/')))
        .query(&[("type", "invoice.payment_succeeded")])
        .query(&[
            ("created[gte]", query.start_ts.get() / 1000),
            ("created[lt]", query.end_ts.get() / 1000),
            ("limit", u64::from(query.limit)),
        ]);
    if let Some(cursor) = &query.starting_after {
        request = request.query(&[("starting_after", cursor)]);
    }
    request.send().await?.error_for_status()?.json().await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReportPage {
    payments: Vec<Payment>,
    next_cursor: Option<String>,
    has_more: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Payment {
    zero_user_id: String,
    total_amount_usd: f64,
}

pub(crate) fn transform_page(page: EventPage, known: &HashMap<String, String>) -> ReportPage {
    let next_cursor = if page.has_more {
        page.data.last().map(|event| event.id.clone())
    } else {
        None
    };
    let payments = page
        .data
        .into_iter()
        .filter_map(|event| {
            let invoice = event.data.object;
            if !matches!(
                invoice.billing_reason.as_deref(),
                Some("subscription_create" | "subscription_update" | "subscription_cycle")
            ) {
                return None;
            }
            Some(Payment {
                zero_user_id: known.get(invoice.customer.as_ref()?)?.clone(),
                total_amount_usd: invoice.amount_paid as f64 / 100.0,
            })
        })
        .collect();
    ReportPage {
        payments,
        next_cursor,
        has_more: page.has_more,
    }
}

pub(crate) async fn report(
    _: super::auth::Internal,
    axum::extract::State(state): axum::extract::State<std::sync::Arc<crate::AppState>>,
    axum::extract::Query(query): axum::extract::Query<ReportQuery>,
) -> Result<axum::Json<ReportPage>, super::CompatError> {
    use axum::http::StatusCode;
    if query.start_ts >= query.end_ts {
        return Err(super::CompatError::new(
            StatusCode::BAD_REQUEST,
            "INVALID_REQUEST",
            "startTs must be less than endTs",
        ));
    }
    let key = state
        .config
        .stripe_api_key
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            super::CompatError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "STRIPE_UNAVAILABLE",
                "Stripe is not configured",
            )
        })?;
    let db = super::pool(&state)?;
    let client = reqwest::Client::new();
    let page = fetch_page(
        "https://api.stripe.com",
        |url| {
            client
                .get(url)
                .bearer_auth(key)
                .header("Stripe-Version", crate::compat::STRIPE_VERSION)
        },
        &query,
    )
    .await
    .map_err(|_| {
        super::CompatError::new(
            StatusCode::BAD_GATEWAY,
            "STRIPE_ERROR",
            "Unable to read invoice events",
        )
    })?;
    let ids: Vec<_> = page.customer_ids().collect();
    // Never attribute an invoice by email or an ambiguous customer mapping.
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT stripe_customer_id, zero_user_id FROM compat_customers WHERE stripe_customer_id = ANY($1)")
        .bind(&ids).fetch_all(db).await?;
    Ok(axum::Json(transform_page(
        page,
        &rows.into_iter().collect(),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use wiremock::{
        matchers::{header, method, path, query_param},
        Mock, MockServer, ResponseTemplate,
    };

    fn event(id: &str, reason: &str, customer: &str, cents: u64) -> Value {
        json!({"id":id,"data":{"object":{"billing_reason":reason,"customer":customer,"amount_paid":cents}}})
    }

    #[test]
    fn payments_are_per_event_in_stripe_order() {
        let page = serde_json::from_value(json!({"has_more":true,"data":[
            event("1","subscription_cycle","cus",1234), event("2","manual","cus",500),
            event("3","subscription_update","cus",0), event("4","subscription_create","cus",12),
            event("5","subscription_cycle","unknown",999)
        ]}))
        .unwrap();
        let known = HashMap::from([("cus".into(), "user".into())]);
        assert_eq!(
            serde_json::to_value(transform_page(page, &known)).unwrap(),
            json!({"payments":[
            {"zeroUserId":"user","totalAmountUsd":12.34},{"zeroUserId":"user","totalAmountUsd":0.0},
            {"zeroUserId":"user","totalAmountUsd":0.12}],"nextCursor":"5","hasMore":true})
        );
    }

    #[test]
    fn empty_filtered_page_keeps_only_a_continuation_cursor() {
        for more in [true, false] {
            let page = serde_json::from_value(
                json!({"has_more":more,"data":[event("last","manual","cus",100)]}),
            )
            .unwrap();
            assert_eq!(
                serde_json::to_value(transform_page(page, &HashMap::new())).unwrap(),
                json!({
                "payments":[],"nextCursor":more.then_some("last"),"hasMore":more})
            );
        }
    }

    #[test]
    fn validates_query_bounds() {
        for (field, value) in [("startTs", 0), ("endTs", -1), ("limit", 0), ("limit", 101)] {
            let mut query = json!({"startTs":1,"endTs":2});
            query[field] = json!(value);
            assert!(serde_json::from_value::<ReportQuery>(query).is_err());
        }
    }

    #[tokio::test]
    async fn fetches_one_half_open_stripe_page() {
        let server = MockServer::start().await;
        for limit in [None, Some(1)] {
            let mut mock = Mock::given(method("GET"))
                .and(path("/v1/events"))
                .and(header("authorization", "Bearer secret"))
                .and(query_param("type", "invoice.payment_succeeded"))
                .and(query_param("created[gte]", "1"))
                .and(query_param("created[lt]", "3"))
                .and(query_param("limit", limit.unwrap_or(100).to_string()));
            let mut query = json!({"startTs":1999,"endTs":3999});
            if let Some(n) = limit {
                query["limit"] = json!(n);
                query["startingAfter"] = json!("evt+previous");
                mock = mock.and(query_param("starting_after", "evt+previous"));
            } else {
                mock = mock.and(|r: &wiremock::Request| {
                    !r.url.query_pairs().any(|(k, _)| k == "starting_after")
                });
            }
            mock.respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"data":[],"has_more":false})),
            )
            .expect(1)
            .mount(&server)
            .await;
            let query = serde_json::from_value(query).unwrap();
            let client = reqwest::Client::new();
            let page = fetch_page(
                &server.uri(),
                |url| client.get(url).bearer_auth("secret"),
                &query,
            )
            .await
            .unwrap();
            assert!(page.data.is_empty());
        }
    }
}
