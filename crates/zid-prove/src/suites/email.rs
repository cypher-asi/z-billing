//! Email sign-up with OPAQUE: the answer says nothing about the address,
//! and no account exists until the emailed link is opened.
//!
//! The proof's addresses are undeliverable (RFC 2606), so it cannot open
//! the links; signing in after verification is covered by the integration
//! tests (`tests/integration/email_sign_up.rs`).

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::api::short;
use crate::ctx::Ctx;
use crate::opaque;

/// Test password: meets the client-side policy (12+ chars, mixed classes).
pub const TEST_PASSWORD: &str = "Zauth-Proof-Test-Pw-2026!";

const SIGN_UP: &str = "/v1/identity/email/register";

pub async fn run(ctx: &mut Ctx) {
    ctx.report
        .section("Email sign-up: same answer for every address, account made by the emailed link");
    let email = ctx.test_email("signup");
    let first = ctx.report.keep(
        "POST /v1/identity/email/register/init+finish answers 202 accepted",
        sign_up(ctx, &email, TEST_PASSWORD).await,
    );
    let Some(first) = first else {
        return;
    };
    let repeated = repeated(ctx, &email, &first).await;
    ctx.report.check(
        "Signing up the same email again answers exactly the same (no enumeration)",
        repeated,
    );
    let no_account = no_account_yet(ctx, &email).await;
    ctx.report.check(
        "Email login fails until the emailed link is opened (no account yet)",
        no_account,
    );
    let unknown = unknown_email_init(ctx).await;
    ctx.report.check(
        "Email login init for an unregistered email answers normally",
        unknown,
    );
    let forged = forged_link(ctx).await;
    ctx.report.check(
        "POST /v1/auth/email/verify refuses a made-up sign-up link (400)",
        forged,
    );
}

async fn sign_up(ctx: &Ctx, email: &str, password: &str) -> Result<(Value, String)> {
    let extra = json!({ "namespace_name": ctx.label() });
    let body = opaque::register(&ctx.api, SIGN_UP, None, (email, password), extra, 202).await?;
    if body != json!({ "status": "accepted" }) {
        bail!("unexpected sign-up answer: {}", short(&body));
    }
    let detail = format!("{email}: 202 {}", short(&body));
    Ok((body, detail))
}

/// A second sign-up for the address (now pending, or taken once its link
/// is opened) must get the same answer as the first.
async fn repeated(ctx: &Ctx, email: &str, first: &Value) -> Result<String> {
    let other_password = "Another-Proof-Test-Pw-2026!";
    let (again, _) = sign_up(ctx, email, other_password).await?;
    if &again != first {
        bail!("answers differ: {} vs {}", short(first), short(&again));
    }
    Ok(format!("both 202 {}", short(&again)))
}

async fn no_account_yet(ctx: &Ctx, email: &str) -> Result<String> {
    match opaque::login(&ctx.api, email, TEST_PASSWORD, None).await {
        Ok(body) => bail!("signed in before the link was opened: {}", short(&body)),
        // Only a real rejection counts: the client's OPAQUE finish fails or
        // the server answers 401.
        Err(error) => {
            let text = format!("{error:#}");
            if text.contains("wrong password") || text.contains("got 401") {
                Ok(text)
            } else {
                bail!("login broke before checking the password: {text}")
            }
        }
    }
}

/// Login init for an email nobody registered must answer like a real one,
/// so sign-in cannot be used to discover accounts.
async fn unknown_email_init(ctx: &Ctx) -> Result<String> {
    let email = ctx.test_email("nobody");
    opaque::login_init_only(&ctx.api, &email).await?;
    Ok("answered with a credential response (no account enumeration)".to_string())
}

async fn forged_link(ctx: &Ctx) -> Result<String> {
    let body = json!({ "token": "00".repeat(32) });
    ctx.api
        .post("/v1/auth/email/verify", None, &body)
        .await?
        .expect_error(400)
}
