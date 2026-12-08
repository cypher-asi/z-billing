//! Test-mode hosted billing acceptance surface. No browser JS or privileged API proxy.
//!
//! Always Stripe test mode, from one of two test accounts (docs/operator-stripe-modes.md):
//! the separate test account (`STRIPE_TEST_API_KEY`) when it is set, which never
//! touches live billing data; otherwise a sandbox deployment whose own
//! `STRIPE_API_KEY` is a test key. A live key alone mounts nothing.
use std::sync::Arc;

use super::{accounts, credits, stripe_test, subscriptions};
use crate::{auth::AuthUser, AppState};
use axum::{
    extract::{Extension, FromRequestParts, Query, Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use z_billing_core::UserId;

const PAGE: &str = "/operator/billing-check";

/// Which Stripe test account serves the page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TestAccount {
    /// `STRIPE_TEST_API_KEY`: separate from live; records stay in the test tables.
    Separate,
    /// The deployment's own `STRIPE_API_KEY` is a test key (a sandbox deployment).
    Sandbox,
}

#[derive(Clone)]
struct Gate {
    account: UserId,
    origin: String,
    test: TestAccount,
}

impl Gate {
    fn configured(state: &AppState) -> Option<Self> {
        if std::env::var("BILLING_CHECK_ENABLED").as_deref() != Ok("true") {
            return None;
        }
        let test = if state.stripe_test.is_some() {
            TestAccount::Separate
        } else if state
            .config
            .stripe_api_key
            .as_deref()?
            .starts_with("sk_test_")
        {
            TestAccount::Sandbox
        } else {
            return None;
        };
        let origin = std::env::var("BILLING_CHECK_ORIGIN").ok()?;
        let url = reqwest::Url::parse(&origin).ok()?;
        if url.scheme() != "https" || url.origin().ascii_serialization() != origin {
            return None;
        }
        Some(Self {
            account: std::env::var("BILLING_CHECK_ACCOUNT_ID")
                .ok()?
                .parse()
                .ok()?,
            origin,
            test,
        })
    }
    fn return_url(&self) -> String {
        format!("{}{PAGE}", self.origin)
    }
}

pub(crate) fn routes(state: &Arc<AppState>) -> Router<Arc<AppState>> {
    let Some(gate) = Gate::configured(state) else {
        return Router::new();
    };
    Router::new()
        .route(PAGE, get(page))
        .route("/operator/billing-check/readback", post(readback))
        .route("/operator/billing-check/checkout", post(checkout))
        .route("/operator/billing-check/portal", post(portal))
        .route_layer(middleware::from_fn_with_state(
            (Arc::clone(state), gate),
            protect,
        ))
}

async fn protect(
    State((state, gate)): State<(Arc<AppState>, Gate)>,
    req: Request,
    next: Next,
) -> Response {
    let result = authorize(&state, &gate, req).await;
    let mut res = match result {
        Ok(req) => next.run(req).await,
        Err(StatusCode::UNAUTHORIZED) => (
            StatusCode::UNAUTHORIZED,
            "Use zero sign in with the designated account, then return to this page.",
        )
            .into_response(),
        Err(status) => status.into_response(),
    };
    sandbox_headers(&mut res);
    res
}

pub(super) fn private_headers(res: &mut Response) {
    for (name, value) in [("cache-control", "no-store"), ("referrer-policy", "no-referrer"), ("content-security-policy", "default-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self' https://checkout.stripe.com https://billing.stripe.com")] { res.headers_mut().insert(name, HeaderValue::from_static(value)); }
}

/// Sandbox responses: the shared private headers, but `same-origin` referrer policy.
/// Under `no-referrer` Chromium sends `Origin: null` on this page's native form POSTs,
/// which the exact-origin guard rejects. `same-origin` sends the real origin (and
/// referrer) on same-origin requests only, and nothing to Stripe or other origins.
/// The live prototype keeps `no-referrer` via `private_headers`.
fn sandbox_headers(res: &mut Response) {
    private_headers(res);
    res.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    // Every response from this surface names its Stripe mode.
    res.headers_mut().insert(stripe_test::MODE_HEADER, HeaderValue::from_static("test"));
}

async fn authorize(
    state: &Arc<AppState>,
    gate: &Gate,
    req: Request,
) -> Result<Request, StatusCode> {
    let (mut parts, body) = req.into_parts();
    // Exactly one Origin header, equal to the configured origin. A missing,
    // opaque (`null`), foreign or repeated Origin is refused.
    if parts.method == Method::POST {
        let mut origins = parts.headers.get_all(header::ORIGIN).iter();
        let single = match (origins.next(), origins.next()) {
            (Some(origin), None) => origin.to_str().ok(),
            _ => None,
        };
        if single != Some(gate.origin.as_str()) {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    // Browser navigation (including the hosted return) uses the existing zero sign in
    // cookie. Validate it through native auth, exactly as for /v1/accounts/me.
    if !parts.headers.contains_key(header::AUTHORIZATION) {
        let mut tokens = parts
            .headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| pair.trim().strip_prefix("access_token="));
        let token = tokens
            .next()
            .filter(|v| !v.is_empty())
            .ok_or(StatusCode::UNAUTHORIZED)?;
        if tokens.next().is_some() {
            return Err(StatusCode::UNAUTHORIZED);
        }
        let value = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| StatusCode::UNAUTHORIZED)?;
        parts.headers.insert(header::AUTHORIZATION, value);
    }
    let auth = AuthUser::from_request_parts(&mut parts, state)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    if auth.user_id != gate.account {
        return Err(StatusCode::FORBIDDEN);
    }
    state
        .store
        .get_account(&auth.user_id)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)?;
    parts.extensions.insert(auth);
    parts.extensions.insert(gate.clone());
    Ok(Request::from_parts(parts, body))
}

async fn page(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthUser>,
    Extension(gate): Extension<Gate>,
) -> Result<Html<String>, StatusCode> {
    if gate.test == TestAccount::Separate {
        // No native account read: native reads can apply due grants to live data.
        let price_verified = subscriptions::operator_test_price(&state).await.is_ok();
        return Ok(render_page(&auth.user_id.to_string(), price_verified, gate.test));
    }
    let account = accounts::get_account(State(state.clone()), auth)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .0;
    let price_verified = subscriptions::operator_price(&state).await.is_ok();
    Ok(render_page(&account.user_id.to_string(), price_verified, gate.test))
}

/// The mode banner every page of this surface starts with.
fn mode_banner(test: TestAccount) -> &'static str {
    match test {
        TestAccount::Separate => "<p role=status><strong>Mode: TEST</strong> · separate Stripe test account. No real money moves. Nothing here is a real charge or appears in live billing, and live billing cannot be reached from this page.</p>",
        TestAccount::Sandbox => "<p role=status><strong>Mode: TEST</strong> · this deployment's own Stripe key is a test key. No real money moves.</p>",
    }
}

fn render_page(user_id: &str, price_verified: bool, test: TestAccount) -> Html<String> {
    let banner = mode_banner(test);
    let reads = match test {
        TestAccount::Separate => "Readback shows only this test account's records.",
        TestAccount::Sandbox => "Native balance reads may apply due grants.",
    };
    let checkout = if price_verified {
        "<p>Pro subscription: USD $20.00 every month, renews until cancelled. Review the final terms on Stripe.</p><form method=post action='/operator/billing-check/checkout'><button>Open test Checkout</button></form>"
    } else {
        "<p>Checkout unavailable: could not verify test price and monthly terms.</p>"
    };
    Html(format!("<!doctype html><meta charset=utf-8><title>Operator billing check</title><h1>Operator billing check — TEST MODE</h1>{banner}<p>Disposable account from zero sign in: {user_id}. Do not use a real payment method.</p>{checkout}<form method=post action='{PAGE}/portal'><button>Open test Customer Portal</button></form><p>A hosted return is not proof of payment. {reads}</p><form method=post action='{PAGE}/readback'><button>Read account, balance and recent transactions</button></form>"))
}

/// Builds the real verified-price page and sandbox headers. With
/// `SANDBOX_BROWSER_FIXTURE_PATH` set it writes them there for
/// `operator-app/e2e/test_sandbox_browser.py`, which serves them on loopback.
/// Not an ignored test: every ignored test in this target must need PostgreSQL
/// (see scripts/test-postgres.py).
#[cfg(test)]
#[test]
fn export_sandbox_browser_page() {
    let path = std::env::var("SANDBOX_BROWSER_FIXTURE_PATH").ok();
    let page = render_page("00000000-0000-4000-8000-000000000001", true, TestAccount::Sandbox);
    let html = page.0.clone();
    let mut res = page.into_response();
    sandbox_headers(&mut res);
    let headers: serde_json::Map<String, serde_json::Value> = res
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                value.to_str().expect("ASCII header value").into(),
            )
        })
        .collect();
    assert_eq!(headers.len(), res.headers().len(), "duplicate header name");
    let fixture = serde_json::json!({ "html": html, "headers": headers });
    if let Some(path) = path {
        std::fs::write(path, fixture.to_string()).expect("write sandbox browser fixture");
    }
}

async fn readback(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthUser>,
    Extension(gate): Extension<Gate>,
) -> Result<Html<String>, StatusCode> {
    if gate.test == TestAccount::Separate {
        return test_readback(&state, &auth).await;
    }
    let balance = credits::get_balance(State(state.clone()), auth.clone())
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .0;
    let account = accounts::get_account(State(state.clone()), auth.clone())
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .0;
    let history = credits::list_transactions(
        State(state),
        auth,
        Query(credits::ListTransactionsQuery {
            limit: 10,
            offset: 0,
        }),
    )
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    .0;
    let mut rows = String::new();
    for tx in history.transactions {
        rows.push_str(&format!(
            "<li>{} · {} · {} cents (balance {} cents)</li>",
            tx.created_at, tx.transaction_type, tx.amount_cents, tx.balance_after_cents
        ));
    }
    if rows.is_empty() {
        rows.push_str("<li>No native transactions recorded.</li>");
    }
    Ok(Html(format!("<!doctype html><meta charset=utf-8><title>Native billing readback</title><h1>Native readback — TEST MODE</h1>{}<p>Account {} · Plan: {} · Balance: {} cents</p><h2>Latest transactions (up to 10)</h2><ul>{rows}</ul><p>These are native ledger entries, not Stripe receipts.</p><a href='{PAGE}'>Return to billing check</a>",mode_banner(gate.test),account.user_id,account.plan,balance.balance_cents)))
}

/// Readback from the separate test account's own records only.
async fn test_readback(state: &AppState, auth: &AuthUser) -> Result<Html<String>, StatusCode> {
    let pool = state.store.payments_pool().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let user = auth.user_id.to_string();
    let customer = stripe_test::customer_for(pool, &user)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let records = stripe_test::recent(pool, &user, customer.as_deref(), 10)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let mut rows = String::new();
    for r in records {
        let amount = match (r.amount_cents, r.currency.as_deref()) {
            (Some(cents), Some(cur)) => format!("{cents} {} minor units", stripe_test::escape(cur)),
            (Some(cents), None) => format!("{cents} minor units"),
            _ => "no amount".into(),
        };
        rows.push_str(&format!(
            "<li>{} · TEST · {} · {amount}</li>",
            r.received_at.to_rfc3339(),
            stripe_test::escape(&r.event_type)
        ));
    }
    if rows.is_empty() {
        rows.push_str("<li>No test-mode Stripe events recorded.</li>");
    }
    let customer = customer.map_or_else(|| "none yet".to_string(), |c| stripe_test::escape(&c));
    Ok(Html(format!("<!doctype html><meta charset=utf-8><title>Test-mode readback</title><h1>Test-mode readback — TEST MODE</h1>{}<p>Account {user} · Test customer: {customer}</p><h2>Latest test-mode Stripe events (up to 10)</h2><ul>{rows}</ul><p>These are Stripe test-mode records (livemode=false). They are not real charges and are kept apart from live billing.</p><a href='{PAGE}'>Return to billing check</a>", mode_banner(TestAccount::Separate))))
}

async fn checkout(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthUser>,
    Extension(gate): Extension<Gate>,
) -> Result<Redirect, StatusCode> {
    if gate.test == TestAccount::Separate {
        let stripe = state.stripe_test.as_ref().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        let price = subscriptions::operator_test_price(&state)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let user = auth.user_id.to_string();
        let customer = match state.store.payments_pool() {
            Some(pool) => stripe_test::customer_for(pool, &user)
                .await
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
            None => None,
        };
        let back = gate.return_url();
        let session = stripe
            .create_subscription_checkout(customer.as_deref(), &user, &price, &back, &back)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        return hosted(session.url.as_deref().ok_or(StatusCode::BAD_GATEWAY)?, "checkout.stripe.com");
    }
    let price = subscriptions::operator_price(&state)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let back = gate.return_url();
    let session = subscriptions::checkout_for(&state, &auth, "pro", &price, &back, &back)
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    hosted(&session.url, "checkout.stripe.com")
}

async fn portal(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthUser>,
    Extension(gate): Extension<Gate>,
) -> Result<Redirect, StatusCode> {
    if gate.test == TestAccount::Separate {
        let stripe = state.stripe_test.as_ref().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        let pool = state.store.payments_pool().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        let customer = stripe_test::customer_for(pool, &auth.user_id.to_string())
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .ok_or(StatusCode::BAD_GATEWAY)?;
        let portal = stripe
            .create_portal_session(&customer, &gate.return_url())
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let url = portal.get("url").and_then(|v| v.as_str()).ok_or(StatusCode::BAD_GATEWAY)?;
        return hosted(url, "billing.stripe.com");
    }
    let session = subscriptions::portal_for(&state, &auth, &gate.return_url())
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    hosted(&session.url, "billing.stripe.com")
}

pub(super) fn hosted(raw: &str, host: &str) -> Result<Redirect, StatusCode> {
    let url = reqwest::Url::parse(raw).map_err(|_| StatusCode::BAD_GATEWAY)?;
    if url.scheme() != "https"
        || url.host_str() != Some(host)
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(StatusCode::BAD_GATEWAY);
    }
    Ok(Redirect::to(url.as_str()))
}
