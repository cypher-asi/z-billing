//! Unit-test prototype for supervised live acceptance. Proxy credentials here
//! are fixtures, not authoritative operator permission.
use super::{
    live_customer, live_evidence,
    operator::{hosted, private_headers},
};
use crate::{
    compat::{auth::User, customers},
    crypto::constant_time_eq,
    AppState,
};
use axum::{
    extract::{Extension, FromRequestParts, Query, Request, State},
    http::{HeaderMap, Method, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use chrono::{DateTime, Months, Utc};
use serde::Deserialize;
use std::sync::Arc;
use z_billing_core::UserId;

const PAGE: &str = "/operator/live-billing";
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
#[derive(Clone)]
struct Gate {
    account: UserId,
    holder: String,
    operator: String,
    proxy_secret: String,
    origin: String,
    until: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}
fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty() && v.trim() == v)
}
impl Gate {
    fn load(state: &AppState) -> Option<Self> {
        if cfg!(feature = "test-auth")
            || env("BILLING_LIVE_ENABLED")?.as_str() != "true"
            || !state
                .config
                .stripe_api_key
                .as_deref()?
                .starts_with("sk_live_")
        {
            return None;
        }
        let origin = env("BILLING_LIVE_ORIGIN")?;
        let url = reqwest::Url::parse(&origin).ok()?;
        if url.scheme() != "https" || url.origin().ascii_serialization() != origin {
            return None;
        }
        let proxy_secret = env("BILLING_LIVE_PROXY_SECRET")?;
        if proxy_secret.len() < 32 {
            return None;
        }
        let _: uuid::Uuid = env("BILLING_LIVE_RUN_ID")?.parse().ok()?;
        if !env("BILLING_LIVE_PORTAL_CONFIG")?.starts_with("bpc_") {
            return None;
        }
        let until = DateTime::parse_from_rfc3339(&env("BILLING_LIVE_UNTIL")?)
            .ok()?
            .with_timezone(&Utc);
        let now = Utc::now();
        let day_end = now.date_naive().and_hms_opt(23, 59, 59)?.and_utc();
        // Stripe accepts whole seconds. Keep this value fixed throughout the run.
        let expires_at = DateTime::from_timestamp(until.min(day_end).timestamp(), 0)?;
        // Leave a bounded read/cancel grace period for the already-approved run.
        if until > Utc::now() + chrono::Duration::days(1)
            || until < Utc::now() - chrono::Duration::days(1)
        {
            return None;
        }
        Some(Self {
            account: env("BILLING_LIVE_ACCOUNT_ID")?.parse().ok()?,
            holder: env("BILLING_LIVE_HOLDER_ID")?,
            operator: env("BILLING_LIVE_OPERATOR_ID")?,
            proxy_secret,
            origin,
            until,
            expires_at,
        })
    }
    fn back(&self) -> String {
        format!("{}{PAGE}", self.origin)
    }
}
fn single<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = h.get_all(name).iter();
    let v = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(v)
}
fn routes(state: &Arc<AppState>) -> Router<Arc<AppState>> {
    let Some(gate) = Gate::load(state) else {
        return Router::new();
    };
    Router::new()
        .route(PAGE, get(page))
        .route("/operator/live-billing/purchase", post(purchase))
        .route("/operator/live-billing/subscribe", post(subscribe))
        .route("/operator/live-billing/cancel", post(cancel))
        .route_layer(middleware::from_fn_with_state(
            (Arc::clone(state), Arc::new(gate)),
            protect,
        ))
}
async fn protect(
    State((state, gate)): State<(Arc<AppState>, Arc<Gate>)>,
    req: Request,
    next: Next,
) -> Response {
    let mut res = match authorize(&state, gate, req).await {
        Ok(req) => next.run(req).await,
        Err(StatusCode::UNAUTHORIZED) => (
            StatusCode::UNAUTHORIZED,
            "Use zero sign in with the designated account, then return to this page.",
        )
            .into_response(),
        Err(code) => code.into_response(),
    };
    private_headers(&mut res);
    res
}
async fn authorize(
    state: &Arc<AppState>,
    gate: Arc<Gate>,
    req: Request,
) -> Result<Request, StatusCode> {
    if gate.until < Utc::now() - chrono::Duration::days(1) {
        return Err(StatusCode::NOT_FOUND);
    }
    let (mut parts, body) = req.into_parts();
    let h = &parts.headers;
    if single(h, "x-billing-operator") != Some(&gate.operator)
        || !single(h, "x-billing-proxy-secret")
            .is_some_and(|v| constant_time_eq(v, &gate.proxy_secret))
    {
        return Err(FORBIDDEN);
    }
    if parts.method == Method::POST && single(h, "origin") != Some(&gate.origin) {
        return Err(FORBIDDEN);
    }
    // Only the holder's existing zero sign in session, never an internal or operator bearer token.
    if h.contains_key("authorization") || h.contains_key("x-app-platform") {
        return Err(FORBIDDEN);
    }
    let user = User::from_request_parts(&mut parts, state)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    if user.0 != gate.holder {
        return Err(FORBIDDEN);
    }
    let account = state
        .store
        .get_account(&gate.account)
        .map_err(|_| UNAVAILABLE)?
        .ok_or(FORBIDDEN)?;
    let customer = account
        .stripe_customer_id
        .filter(|v| v.starts_with("cus_"))
        .ok_or(FORBIDDEN)?;
    if user.0 != gate.account.to_string()
        && customers::lookup(state, &user.0)
            .await
            .map_err(|_| UNAVAILABLE)?
            .as_deref()
            != Some(&customer)
    {
        return Err(FORBIDDEN);
    }
    parts.extensions.insert(gate);
    Ok(Request::from_parts(parts, body))
}
#[derive(Deserialize)]
struct Return {
    session_id: Option<String>,
}
fn renewal() -> Result<String, StatusCode> {
    Utc::now()
        .date_naive()
        .checked_add_months(Months::new(1))
        .map(|d| d.to_string())
        .ok_or(UNAVAILABLE)
}
fn safe(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
async fn page(
    State(state): State<Arc<AppState>>,
    Extension(g): Extension<Arc<Gate>>,
    Query(q): Query<Return>,
) -> Result<Html<String>, StatusCode> {
    let customer = live_customer::inspect(&state, &g.account, &g.holder).await?;
    let evidence = if let Some(id) = q.session_id {
        live_evidence::verify(&state, &g.account, &g.holder, &id).await?
    } else {
        "No Checkout settlement verified on this view.".into()
    };
    let mut forms = String::new();
    if Utc::now() + chrono::Duration::minutes(31) <= g.expires_at {
        forms.push_str(&format!("<h2>One-time credits</h2><p>USD $5.00 once, for 500 credit cents. No renewal.</p><form method=post action='{PAGE}/purchase'><label><input required type=checkbox name=consent value=purchase>I am the account holder and choose the USD $5.00 purchase.</label> <button>Review one-time payment at Stripe</button></form>"));
        let price = env("STRIPE_PRICE_PRO").unwrap_or_default();
        if customer.can_subscribe
            && state
                .stripe
                .as_ref()
                .ok_or(UNAVAILABLE)?
                .live_pro_terms(&price)
                .await
                .is_ok()
        {
            let date = renewal()?;
            forms.push_str(&format!("<h2>Pro subscription</h2><p>USD $20.00 due on confirmation, then USD $20.00 every month until cancelled. Next renewal: {date} UTC if confirmed today. Cancel before renewal in the hosted Portal to stop the next charge; access continues through the paid period. No automatic refund.</p><form method=post action='{PAGE}/subscribe'><input type=hidden name=renewal value='{date}'><label><input required type=checkbox name=consent value=subscribe>I am the account holder and choose these recurring terms.</label> <button>Review recurring subscription at Stripe</button></form>"));
        } else {
            forms.push_str("<p>New subscription unavailable.</p>");
        }
    } else {
        forms.push_str("<p>Payment window closed. No new Checkout sessions.</p>");
    }
    if customer.can_cancel {
        forms.push_str(&format!("<form method=post action='{PAGE}/cancel'><button>Review end-of-period cancellation at Stripe</button></form>"));
    }
    Ok(render_page(
        &g.holder,
        &g.account,
        &customer.summary,
        &evidence,
        &forms,
    ))
}

fn render_page(
    holder: &str,
    account: &UserId,
    summary: &str,
    evidence: &str,
    forms: &str,
) -> Html<String> {
    let evidence = safe(evidence);
    Html(format!("<!doctype html><meta charset=utf-8><title>Supervised live billing</title><h1>LIVE billing — real money</h1><p>Account holder from zero sign in: {} · native account: {}.</p><p>{}</p><p>{evidence}</p>{forms}<p>No charge is submitted here. Only confirm on Stripe if its amount, recurrence and customer match your approval. If settlement is pending, refresh the return page, not Checkout.</p>",safe(holder),account,safe(summary)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_page_names_zero_sign_in() {
        let account = "00000000-0000-4000-8000-000000000001".parse().unwrap();
        let Html(body) = render_page("holder", &account, "summary", "evidence", "");
        assert!(body.contains("zero sign in"));
    }
}
// Reuse the release-hold test's credential and panic-on-access store fixtures.
mod guard_tests {
    use crate as z_billing_service;
    include!("../../tests/operator_live_billing.rs");

    fn fixture_server(key: &str, change: Option<(&str, Option<&str>)>) -> TestServer {
        let state = Arc::new(state(key, change));
        TestServer::new(super::routes(&state).with_state(state)).unwrap()
    }

    #[tokio::test]
    async fn invalid_live_gate_is_absent() {
        let _guard = ENV.lock().await;
        let holder = cookie(ACCOUNT);
        let valid = credentials(&holder);
        let far = (Utc::now() + chrono::Duration::hours(25)).to_rfc3339();
        for (key, change) in [
            (LIVE, Some(("ENABLED", Some("false")))),
            ("sk_test_fixture", None),
            (LIVE, Some(("ACCOUNT_ID", Some("invalid")))),
            (LIVE, Some(("ORIGIN", Some("https://operator.example.test/")))),
            (LIVE, Some(("HOLDER_ID", None))),
            (LIVE, Some(("OPERATOR_ID", None))),
            (LIVE, Some(("PROXY_SECRET", Some("short")))),
            (LIVE, Some(("RUN_ID", Some("invalid")))),
            (LIVE, Some(("UNTIL", Some("invalid")))),
            (LIVE, Some(("UNTIL", Some(far.as_str())))),
            (LIVE, Some(("PORTAL_CONFIG", None))),
            (LIVE, Some(("PORTAL_CONFIG", Some("invalid")))),
            (LIVE, Some(("UNTIL", Some("2000-01-01T00:00:00Z")))),
        ] {
            let app = fixture_server(key, change);
            for path in ROUTES {
                valid.request(&app, path).await.assert_status_not_found();
            }
        }
    }

    #[tokio::test]
    async fn live_gate_rejects_before_provider_or_store() {
        let _guard = ENV.lock().await;
        let holder = cookie(ACCOUNT);
        let valid = credentials(&holder);
        let other = cookie(OTHER);
        let app = fixture_server(LIVE, None);
        for path in ROUTES {
            if cfg!(feature = "test-auth") {
                valid.request(&app, path).await.assert_status_not_found();
                continue;
            }
            for creds in [
                Credentials { operator: None, ..valid },
                Credentials { operator: Some("other"), ..valid },
                Credentials { secret: None, ..valid },
                Credentials { secret: Some("wrong"), ..valid },
                Credentials { cookie: Some(&other), ..valid },
            ] {
                creds.request(&app, path).await.assert_status_forbidden();
            }
            for header in ["x-billing-operator", "x-billing-proxy-secret"] {
                valid.request(&app, path).add_header(header, "spoofed").await.assert_status_forbidden();
            }
            let missing = Credentials { cookie: None, ..valid }.request(&app, path).await;
            missing.assert_status_unauthorized();
            assert!(missing.text().contains("zero sign in"));
            if path != ROUTES[0] {
                for origin in [None, Some(FOREIGN)] {
                    Credentials { origin, ..valid }.request(&app, path).await.assert_status_forbidden();
                }
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Consent {
    consent: String,
    renewal: Option<String>,
}
async fn purchase(
    State(s): State<Arc<AppState>>,
    Extension(g): Extension<Arc<Gate>>,
    Form(f): Form<Consent>,
) -> Result<Redirect, StatusCode> {
    checkout(&s, &g, f, false).await
}
async fn subscribe(
    State(s): State<Arc<AppState>>,
    Extension(g): Extension<Arc<Gate>>,
    Form(f): Form<Consent>,
) -> Result<Redirect, StatusCode> {
    checkout(&s, &g, f, true).await
}
async fn checkout(s: &AppState, g: &Gate, f: Consent, sub: bool) -> Result<Redirect, StatusCode> {
    let date = renewal()?;
    if Utc::now() + chrono::Duration::minutes(31) > g.expires_at
        || f.consent != if sub { "subscribe" } else { "purchase" }
        || (sub && f.renewal.as_deref() != Some(&date))
    {
        return Err(StatusCode::CONFLICT);
    }
    let customer = live_customer::inspect(s, &g.account, &g.holder).await?;
    if sub && !customer.can_subscribe {
        return Err(StatusCode::CONFLICT);
    }
    let stripe = s.stripe.as_ref().ok_or(UNAVAILABLE)?;
    let price = if sub {
        env("STRIPE_PRICE_PRO").ok_or(UNAVAILABLE)?
    } else {
        String::new()
    };
    let back = g.back();
    let success = format!("{back}?session_id={{CHECKOUT_SESSION_ID}}");
    let url = stripe
        .live_hosted(
            sub,
            &g.account.to_string(),
            &customer.customer_id,
            &price,
            &success,
            &back,
            &date,
            g.expires_at,
        )
        .await
        .map_err(|_| UNAVAILABLE)?;
    hosted(&url, "checkout.stripe.com")
}
async fn cancel(
    State(s): State<Arc<AppState>>,
    Extension(g): Extension<Arc<Gate>>,
) -> Result<Redirect, StatusCode> {
    hosted(
        &live_customer::cancel_portal(&s, &g.account, &g.holder, &g.back()).await?,
        "billing.stripe.com",
    )
}
