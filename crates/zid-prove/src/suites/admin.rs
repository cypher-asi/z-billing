//! Admin routes and API-key integrations.
//!
//! Always checks that a normal session is refused by the admin routes. With
//! `ZID_PROVE_ADMIN_IDENTITY_ID` (an id the server lists in
//! `ADMIN_IDENTITY_IDS`) it registers that identity, signs in and exercises
//! every admin route: integration registration, API-key use, rotation and
//! revocation, webhook settings, identity disable/enable, token-family
//! revocation and a forced signing-key rotation.

use anyhow::{bail, Result};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::api::{field, short};
use crate::ctx::{machine_session, Ctx, Session};
use crate::keys::{now, SelfCustody};

const STREAM: &str = "/v1/events/stream";

pub async fn run(ctx: &mut Ctx, regular: &Session, managed_identity: Option<&str>) {
    ctx.report.section("Admin routes and integration API keys");
    let refused = non_admin_refused(ctx, regular).await;
    ctx.report
        .check("Admin routes refuse a non-admin session (403)", refused);
    let anonymous = ctx.api.get_status(STREAM, Some("zid_sk_not-a-key")).await;
    let anonymous = anonymous.and_then(|status| match status {
        401 => Ok("HTTP 401".to_string()),
        other => bail!("expected HTTP 401, got {other}"),
    });
    ctx.report.check(
        "GET /v1/events/stream refuses an unknown API key",
        anonymous,
    );

    let Some(admin_id) = ctx.admin_identity_id else {
        ctx.report.skip(
            "Admin routes with an admin session",
            "ZID_PROVE_ADMIN_IDENTITY_ID not given to the proof",
        );
        return;
    };
    let Some(admin) = ctx.report.keep(
        "Register and sign in the admin identity",
        admin_session(ctx, admin_id).await,
    ) else {
        return;
    };
    integrations(ctx, &admin).await;
    let identity = toggle_identity(ctx, &admin, managed_identity).await;
    ctx.report.check(
        "POST /v1/admin/identities/:id/disable then /enable",
        identity,
    );
    let family = admin_post(
        ctx,
        &admin,
        &format!("/v1/admin/token-families/{}/revoke", Uuid::new_v4()),
    )
    .await;
    ctx.report
        .check("POST /v1/admin/token-families/:id/revoke", family);
    let rotated = rotate_signing_key(ctx, &admin).await;
    ctx.report.check(
        "POST /v1/admin/signing-keys/rotate (forced rotation)",
        rotated,
    );
}

async fn non_admin_refused(ctx: &Ctx, session: &Session) -> Result<String> {
    ctx.api
        .post("/v1/admin/signing-keys/rotate", session.token(), &json!({}))
        .await?
        .expect_error(403)
}

async fn admin_session(ctx: &Ctx, admin_id: Uuid) -> Result<(Session, String)> {
    let keys = SelfCustody::generate_with_id(admin_id, &ctx.label())?;
    let body = keys.creation_body(&ctx.label(), now())?;
    let reply = ctx.api.post("/v1/identity", None, &body).await?;
    if reply.status != 200 {
        bail!(
            "creating identity {admin_id}: HTTP {} {} (each run needs a fresh admin id)",
            reply.status,
            short(&reply.body)
        );
    }
    let session = machine_session(&ctx.api, &keys.machine).await?;
    Ok((session, format!("admin identity {admin_id}")))
}

async fn admin_post(ctx: &Ctx, admin: &Session, path: &str) -> Result<String> {
    let body = ctx
        .api
        .post(path, admin.token(), &json!({}))
        .await?
        .expect(200)?;
    Ok(short(&body))
}

/// Status of the event stream with `api_key`, as a check result.
async fn stream_status(ctx: &Ctx, api_key: &str, expected: u16) -> Result<()> {
    let status = ctx.api.get_status(STREAM, Some(api_key)).await?;
    if status != expected {
        bail!("event stream with this key: expected HTTP {expected}, got {status}");
    }
    Ok(())
}

async fn integrations(ctx: &mut Ctx, admin: &Session) {
    let registered = register(ctx, admin).await;
    let Some((service_id, first_key)) = ctx
        .report
        .keep("POST /v1/admin/integrations issues an API key", registered)
    else {
        return;
    };
    let used = stream_status(ctx, &first_key, 200)
        .await
        .map(|()| "HTTP 200".to_string());
    ctx.report
        .check("The API key opens GET /v1/events/stream", used);
    let rotated = rotate_key(ctx, admin, service_id, &first_key).await;
    let second_key = ctx.report.keep(
        "POST /v1/admin/integrations/:id/keys rotates the key (old one refused)",
        rotated,
    );
    let webhook = set_webhook(ctx, admin, service_id).await;
    ctx.report
        .check("PUT /v1/admin/integrations/:id/webhook", webhook);
    if let Some(key) = second_key {
        let revoked = revoke(ctx, admin, service_id, &key).await;
        ctx.report.check(
            "POST /v1/admin/integrations/:id/revoke (its key is then refused)",
            revoked,
        );
    }
}

async fn register(ctx: &Ctx, admin: &Session) -> Result<((Uuid, String), String)> {
    let body = json!({
        "service_name": ctx.label(),
        "scopes": ["events:machine_revoked", "events:session_revoked"],
    });
    let reply = ctx
        .api
        .post("/v1/admin/integrations", admin.token(), &body)
        .await?
        .expect(200)?;
    let service_id: Uuid = field(&reply, "service_id")?.parse()?;
    let api_key = field(&reply, "api_key")?;
    if !api_key.starts_with("zid_sk_") {
        bail!("unexpected key format");
    }
    Ok(((service_id, api_key), format!("service {service_id}")))
}

async fn rotate_key(
    ctx: &Ctx,
    admin: &Session,
    service_id: Uuid,
    old_key: &str,
) -> Result<(String, String)> {
    let path = format!("/v1/admin/integrations/{service_id}/keys");
    let reply: Value = ctx
        .api
        .post(&path, admin.token(), &json!({ "grace_seconds": 0 }))
        .await?
        .expect(200)?;
    let new_key = field(&reply, "api_key")?;
    stream_status(ctx, old_key, 401).await?;
    stream_status(ctx, &new_key, 200).await?;
    Ok((new_key, "old key HTTP 401, new key HTTP 200".to_string()))
}

async fn set_webhook(ctx: &Ctx, admin: &Session, service_id: Uuid) -> Result<String> {
    let path = format!("/v1/admin/integrations/{service_id}/webhook");
    let body = json!({ "url": "https://hooks.example.com/zauth-proof", "secret": "ab".repeat(32) });
    ctx.api
        .put(&path, admin.token(), &body)
        .await?
        .expect(200)?;
    Ok("webhook set".to_string())
}

async fn revoke(ctx: &Ctx, admin: &Session, service_id: Uuid, key: &str) -> Result<String> {
    admin_post(
        ctx,
        admin,
        &format!("/v1/admin/integrations/{service_id}/revoke"),
    )
    .await?;
    stream_status(ctx, key, 401).await?;
    Ok("revoked; key HTTP 401".to_string())
}

async fn toggle_identity(ctx: &Ctx, admin: &Session, target: Option<&str>) -> Result<String> {
    let Some(target) = target else {
        bail!("no managed identity from the email suite to use as the target");
    };
    admin_post(
        ctx,
        admin,
        &format!("/v1/admin/identities/{target}/disable"),
    )
    .await?;
    admin_post(ctx, admin, &format!("/v1/admin/identities/{target}/enable")).await?;
    Ok(format!("identity {target} disabled and re-enabled"))
}

async fn rotate_signing_key(ctx: &Ctx, admin: &Session) -> Result<String> {
    let reply = ctx
        .api
        .post("/v1/admin/signing-keys/rotate", admin.token(), &json!({}))
        .await?
        .expect(200)?;
    let kid = field(&reply, "kid")?;
    let jwks = ctx
        .api
        .get("/.well-known/jwks.json", None)
        .await?
        .expect(200)?;
    let listed = jwks["keys"].as_array().is_some_and(|keys| {
        keys.iter()
            .any(|key| key["kid"] == Value::String(kid.clone()))
    });
    if !listed {
        bail!("new kid {kid} missing from the JWKS: {}", short(&jwks));
    }
    Ok(format!("new key {kid} published in the JWKS"))
}
