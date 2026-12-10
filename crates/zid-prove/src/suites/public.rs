//! Public endpoints: health, readiness, JWKS, auth guards, cron, integrations.

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::api::{field, short};
use crate::ctx::Ctx;

pub async fn run(ctx: &mut Ctx) {
    ctx.report.section("Service health and public endpoints");
    let health = health(ctx).await;
    ctx.report.check("GET /health reports ok", health);
    let ready = ready(ctx).await;
    ctx.report
        .check("GET /ready reports the database connected", ready);
    let jwks = jwks(ctx).await;
    ctx.jwks = ctx.report.keep(
        "GET /.well-known/jwks.json publishes an Ed25519 token key",
        jwks,
    );
    let guard = guard(ctx).await;
    ctx.report
        .check("GET /v1/identity without a token is refused (401)", guard);
    let forged = forged_token(ctx).await;
    ctx.report
        .check("A forged bearer token is refused (401)", forged);
    cron(ctx).await;
    let integrations = integrations(ctx).await;
    ctx.report
        .check("Integrations are registered by admins only", integrations);
}

async fn health(ctx: &Ctx) -> Result<String> {
    let body = ctx.api.get("/health", None).await?.expect(200)?;
    if body["status"] != "ok" {
        bail!("status is {}", body["status"]);
    }
    // Older deployments have no commit field; it is reported, not required.
    let commit = body["commit_short"].as_str().unwrap_or("not reported");
    Ok(format!(
        "version {}, commit {commit}",
        field(&body, "version")?
    ))
}

async fn ready(ctx: &Ctx) -> Result<String> {
    let body = ctx.api.get("/ready", None).await?.expect(200)?;
    if body["status"] != "ready" || body["database"] != "connected" {
        bail!("not ready: {}", short(&body));
    }
    Ok("database connected".to_string())
}

async fn jwks(ctx: &Ctx) -> Result<(Value, String)> {
    let body = ctx
        .api
        .get("/.well-known/jwks.json", None)
        .await?
        .expect(200)?;
    let keys = body["keys"].as_array().cloned().unwrap_or_default();
    let Some(key) = keys.first() else {
        bail!("no keys published");
    };
    if key["kty"] != "OKP" || key["crv"] != "Ed25519" || key["alg"] != "EdDSA" {
        bail!("unexpected key type: {}", short(key));
    }
    let detail = format!("{} key(s), kid {}", keys.len(), key["kid"]);
    Ok((body, detail))
}

async fn guard(ctx: &Ctx) -> Result<String> {
    ctx.api.get("/v1/identity", None).await?.expect_error(401)
}

async fn forged_token(ctx: &Ctx) -> Result<String> {
    let forged = "eyJhbGciOiJFZERTQSJ9.eyJzdWIiOiJ4In0.c2lnbmF0dXJl";
    ctx.api
        .get("/v1/identity", Some(forged))
        .await?
        .expect_error(401)
}

async fn cron(ctx: &mut Ctx) {
    let unauthorized = async {
        ctx.api
            .get("/cron/cleanup", Some("not-the-secret"))
            .await?
            .expect_error(401)
    }
    .await;
    ctx.report.check(
        "GET /cron/cleanup refuses a wrong secret (401)",
        unauthorized,
    );
    let Some(secret) = ctx.cron_secret.clone() else {
        ctx.report.skip(
            "GET /cron/cleanup with CRON_SECRET runs cleanup",
            "CRON_SECRET not given to the proof",
        );
        return;
    };
    let authorized = async {
        let body = ctx
            .api
            .get("/cron/cleanup", Some(&secret))
            .await?
            .expect(200)?;
        Ok(format!("removed: {}", short(&body)))
    }
    .await;
    ctx.report.check(
        "GET /cron/cleanup with CRON_SECRET runs cleanup",
        authorized,
    );
    let rotation = rotate_signing_key(ctx, &secret).await;
    ctx.report.check(
        "GET /cron/rotate-signing-key with CRON_SECRET checks the key age",
        rotation,
    );
}

/// The daily rotation trigger: refused without the secret, then answers
/// whether it rotated (normally not: the key is younger than the period).
async fn rotate_signing_key(ctx: &Ctx, secret: &str) -> Result<String> {
    ctx.api
        .get("/cron/rotate-signing-key", Some("not-the-secret"))
        .await?
        .expect_error(401)?;
    let body = ctx
        .api
        .get("/cron/rotate-signing-key", Some(secret))
        .await?
        .expect(200)?;
    Ok(format!("answer: {}", short(&body)))
}

/// Integration services are registered by admins and authenticate with API
/// keys; self-registration by client certificate no longer exists, and the
/// admin routes need a session.
async fn integrations(ctx: &Ctx) -> Result<String> {
    let body = json!({ "service_name": ctx.label(), "scopes": [] });
    let reply = ctx
        .api
        .post("/v1/integrations/register", None, &body)
        .await?;
    if !matches!(reply.status, 404 | 405) {
        bail!(
            "self-registration answered HTTP {}: {}",
            reply.status,
            short(&reply.body)
        );
    }
    ctx.api
        .post("/v1/admin/integrations", None, &body)
        .await?
        .expect_error(401)?;
    Ok("no self-registration; admin route needs a session (401)".to_string())
}
