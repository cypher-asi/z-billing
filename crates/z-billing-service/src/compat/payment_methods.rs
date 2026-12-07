//! Saved payment methods for the authenticated payments user.
use std::{sync::Arc, time::Duration};

use axum::{
    extract::{rejection::JsonRejection, Path, State},
    http::StatusCode,
    routing::get,
    Json, Router,
};
use reqwest::{Client, Method, RequestBuilder};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};

use super::{auth::User, customers, CompatError};
use crate::state::AppState;

type Reply = Result<Json<Value>, CompatError>;

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/payment-methods", get(list).post(add))
        .route("/api/payment-methods/:id", get(retrieve).delete(remove))
}

fn not_found() -> CompatError {
    CompatError::new(
        StatusCode::NOT_FOUND,
        "PAYMENT_METHOD_NOT_FOUND",
        "Payment method not found",
    )
}

fn invalid() -> CompatError {
    CompatError::new(
        StatusCode::BAD_REQUEST,
        "VALIDATION_ERROR",
        "Invalid paymentMethodId",
    )
}

fn stripe_error() -> CompatError {
    CompatError::new(
        StatusCode::BAD_GATEWAY,
        "STRIPE_ERROR",
        "Payment method request failed",
    )
}

#[derive(Deserialize)]
struct Add {
    #[serde(rename = "paymentMethodId")]
    id: String,
}

#[derive(Deserialize)]
struct PaymentMethod {
    id: String,
    customer: Option<String>,
    card: Option<Card>,
}

#[derive(Deserialize, Default)]
struct Card {
    brand: Option<String>,
    last4: Option<String>,
    exp_month: Option<u32>,
    exp_year: Option<u32>,
}

impl PaymentMethod {
    fn formatted(self) -> Value {
        let card = self.card.unwrap_or_default();
        json!({"id": self.id, "brand": card.brand.as_deref().unwrap_or("unknown"),
            "last4": card.last4.as_deref().unwrap_or("****"), "expMonth": card.exp_month.unwrap_or_default(),
            "expYear": card.exp_year.unwrap_or_default()})
    }
}

// Validate before interpolating a single Stripe object ID into a fixed path.
fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

struct Stripe<'a> {
    client: Client,
    collection: &'a str,
    key: &'a str,
}

impl<'a> Stripe<'a> {
    fn for_state(state: &'a AppState) -> Result<Self, CompatError> {
        let key = state
            .config
            .stripe_api_key
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CompatError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "STRIPE_UNAVAILABLE",
                    "Stripe is not configured",
                )
            })?;
        Self::new("https://api.stripe.com/v1/payment_methods", key)
    }

    fn new(collection: &'a str, key: &'a str) -> Result<Self, CompatError> {
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| stripe_error())?;
        Ok(Self {
            client,
            collection,
            key,
        })
    }

    async fn send<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, CompatError> {
        let response = request
            .bearer_auth(self.key)
            .header("Stripe-Version", crate::compat::STRIPE_VERSION)
            .send()
            .await
            .map_err(|_| stripe_error())?;
        if !response.status().is_success() {
            return Err(stripe_error());
        }
        response.json().await.map_err(|_| stripe_error())
    }

    async fn list(&self, customer: &str) -> Reply {
        #[derive(Deserialize)]
        struct Page {
            data: Vec<PaymentMethod>,
        }
        let page: Page = self
            .send(
                self.client
                    .get(self.collection)
                    .query(&[("customer", customer), ("type", "card")]),
            )
            .await?;
        Ok(Json(
            json!({"paymentMethods": page.data.into_iter().map(PaymentMethod::formatted).collect::<Vec<_>>(), "stripeCustomerId": customer}),
        ))
    }

    async fn attach(&self, id: &str, customer: &str) -> Reply {
        if !safe_id(id) {
            return Err(invalid());
        }
        let pm: PaymentMethod = self
            .send(
                self.client
                    .post(format!("{}/{id}/attach", self.collection))
                    .form(&[("customer", customer)]),
            )
            .await?;
        Ok(Json(
            json!({"paymentMethod": pm.formatted(), "stripeCustomerId": customer}),
        ))
    }

    async fn owned(&self, id: &str, customer: &str, detach: bool) -> Reply {
        if !safe_id(id) {
            return Err(not_found());
        }
        let url = format!("{}/{id}", self.collection);
        let pm: PaymentMethod = self
            .send(self.client.get(&url))
            .await
            .map_err(|_| not_found())?;
        if pm.customer.as_deref() != Some(customer) {
            return Err(not_found());
        }
        if detach {
            self.send::<Value>(self.client.request(Method::POST, format!("{url}/detach")))
                .await
                .map_err(|_| not_found())?;
            Ok(Json(json!({"success": true})))
        } else {
            Ok(Json(json!({"paymentMethod": pm.formatted()})))
        }
    }
}

/// Accept an already-owned method; never reinterpret an attach failure as success.
pub(super) async fn ensure_attached(
    state: &AppState,
    origin: &str,
    id: &str,
    customer: &str,
) -> Result<(), CompatError> {
    if !safe_id(id) {
        return Err(invalid());
    }
    let key = state
        .config
        .stripe_api_key
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(stripe_error)?;
    let collection = format!("{origin}/v1/payment_methods");
    let stripe = Stripe::new(&collection, key)?;
    let url = format!("{collection}/{id}");
    let pm: PaymentMethod = stripe.send(stripe.client.get(&url)).await?;
    if pm.id != id {
        return Err(stripe_error());
    }
    match pm.customer.as_deref() {
        Some(owner) if owner == customer => Ok(()),
        Some(_) => Err(not_found()),
        None => {
            let attached: PaymentMethod = stripe
                .send(
                    stripe
                        .client
                        .post(format!("{url}/attach"))
                        .form(&[("customer", customer)]),
                )
                .await?;
            if attached.id != id || attached.customer.as_deref() != Some(customer) {
                return Err(stripe_error());
            }
            Ok(())
        }
    }
}

async fn list(User(user): User, State(state): State<Arc<AppState>>) -> Reply {
    let Some(customer) = customers::lookup(&state, &user)
        .await?
        .filter(|s| !s.is_empty())
    else {
        return Ok(Json(
            json!({"paymentMethods": [], "stripeCustomerId": null}),
        ));
    };
    Stripe::for_state(&state)?.list(&customer).await
}

async fn add(
    User(user): User,
    State(state): State<Arc<AppState>>,
    body: Result<Json<Add>, JsonRejection>,
) -> Reply {
    let Json(body) = body.map_err(|_| invalid())?;
    if !safe_id(&body.id) {
        return Err(invalid());
    }
    let stripe = Stripe::for_state(&state)?;
    let customer = customers::ensure(&state, &user).await?;
    stripe.attach(&body.id, &customer).await
}

async fn item(state: &AppState, user: &str, id: &str, detach: bool) -> Reply {
    let customer = customers::lookup(state, user)
        .await?
        .filter(|s| !s.is_empty())
        .ok_or_else(not_found)?;
    Stripe::for_state(state)
        .map_err(|_| not_found())?
        .owned(id, &customer, detach)
        .await
}

async fn retrieve(
    User(user): User,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Reply {
    item(&state, &user, &id, false).await
}
async fn remove(
    User(user): User,
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Reply {
    item(&state, &user, &id, true).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        matchers::{body_string, header, method, path, query_param},
        Mock, MockServer, ResponseTemplate,
    };

    #[tokio::test]
    async fn list_attach_get_and_detach() {
        let server = MockServer::start().await;
        let url = format!("{}/v1/payment_methods", server.uri());
        let stripe = Stripe::new(&url, "test-key").unwrap();
        let pm = json!({"id":"pm_1", "customer":"cus_1", "card":{"brand":"visa","last4":"1234","exp_month":3,"exp_year":2030}});
        let formatted =
            json!({"id":"pm_1","brand":"visa","last4":"1234","expMonth":3,"expYear":2030});
        Mock::given(method("GET"))
            .and(path("/v1/payment_methods"))
            .and(query_param("customer", "cus_1"))
            .and(query_param("type", "card"))
            .and(header("authorization", "Bearer test-key"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data":[{"id":"pm_2","card":null}]})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/payment_methods/pm_1/attach"))
            .and(body_string("customer=cus_1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&pm))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/payment_methods/pm_1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&pm))
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/payment_methods/pm_1/detach"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&pm))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            stripe.list("cus_1").await.unwrap().0,
            json!({"paymentMethods":[{"id":"pm_2","brand":"unknown","last4":"****","expMonth":0,"expYear":0}],"stripeCustomerId":"cus_1"})
        );
        assert_eq!(
            stripe.attach("pm_1", "cus_1").await.unwrap().0,
            json!({"paymentMethod":formatted,"stripeCustomerId":"cus_1"})
        );
        assert_eq!(
            stripe.owned("pm_1", "cus_1", false).await.unwrap().0,
            json!({"paymentMethod":formatted})
        );
        assert_eq!(
            stripe.owned("pm_1", "cus_1", true).await.unwrap().0,
            json!({"success":true})
        );
    }

    #[tokio::test]
    async fn cross_user_detach_is_never_sent() {
        let server = MockServer::start().await;
        let url = format!("{}/v1/payment_methods", server.uri());
        let stripe = Stripe::new(&url, "test-key").unwrap();
        Mock::given(method("GET"))
            .and(path("/v1/payment_methods/pm_other"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id":"pm_other","customer":"cus_other"})),
            )
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        for detach in [false, true] {
            let err = stripe
                .owned("pm_other", "cus_me", detach)
                .await
                .unwrap_err();
            assert_eq!(
                (err.0, err.1, err.2.as_str()),
                (
                    StatusCode::NOT_FOUND,
                    "PAYMENT_METHOD_NOT_FOUND",
                    "Payment method not found"
                )
            );
        }
    }
}
