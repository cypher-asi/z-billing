//! Session lifecycle: refresh rotation, reuse detection and revocation.

use anyhow::{bail, Result};
use serde_json::json;

use crate::api::{field, short};
use crate::ctx::{machine_session, Ctx, Session};
use crate::suites::self_custody::SelfCustodyRun;

pub async fn run(ctx: &mut Ctx, identity: &SelfCustodyRun) {
    ctx.report.section("Sessions and tokens");
    let session = match machine_session(&ctx.api, &identity.keys.machine).await {
        Ok(session) => session,
        Err(error) => {
            ctx.report
                .check("Second machine login for the session tests", Err(error));
            return;
        }
    };
    let refreshed = ctx.report.keep(
        "POST /v1/auth/refresh rotates the token pair",
        refresh(ctx, &session).await,
    );
    if let Some(refreshed) = refreshed {
        let reuse = reuse(ctx, &session, &refreshed).await;
        ctx.report.check(
            "Reusing a spent refresh token is refused and revokes the family",
            reuse,
        );
    }
    let revoked = revoke(ctx, identity).await;
    ctx.report.check(
        "POST /v1/session/revoke ends a session (its token then gets 401)",
        revoked,
    );
}

fn refresh_body(session: &Session) -> serde_json::Value {
    json!({
        "refresh_token": session.refresh_token,
        "session_id": session.session_id,
        "machine_id": session.machine_id,
    })
}

async fn refresh(ctx: &Ctx, session: &Session) -> Result<(Session, String)> {
    let body = ctx
        .api
        .post("/v1/auth/refresh", None, &refresh_body(session))
        .await?
        .expect(200)?;
    let next = Session {
        access_token: field(&body, "access_token")?,
        refresh_token: field(&body, "refresh_token")?,
        session_id: session.session_id.clone(),
        machine_id: session.machine_id.clone(),
    };
    if next.refresh_token == session.refresh_token {
        bail!("refresh token was not rotated");
    }
    crate::ctx::identity_of(&ctx.api, &next.access_token).await?;
    let detail = format!(
        "new access token works, expires {}",
        field(&body, "expires_at")?
    );
    Ok((next, detail))
}

async fn reuse(ctx: &Ctx, spent: &Session, current: &Session) -> Result<String> {
    let reply = ctx
        .api
        .post("/v1/auth/refresh", None, &refresh_body(spent))
        .await?;
    if reply.status < 400 {
        bail!("spent refresh token accepted: HTTP {}", reply.status);
    }
    let after = ctx
        .api
        .post("/v1/auth/refresh", None, &refresh_body(current))
        .await?;
    if after.status < 400 {
        bail!("the family's newer refresh token still works after reuse");
    }
    Ok(format!(
        "reuse HTTP {} {}; newer refresh token then HTTP {}",
        reply.status,
        reply.error_code(),
        after.status
    ))
}

async fn revoke(ctx: &Ctx, identity: &SelfCustodyRun) -> Result<String> {
    let victim = machine_session(&ctx.api, &identity.keys.machine).await?;
    let body = json!({ "session_id": victim.session_id });
    let reply = ctx
        .api
        .post("/v1/session/revoke", victim.token(), &body)
        .await?;
    if reply.status != 204 {
        bail!("revoke HTTP {}: {}", reply.status, short(&reply.body));
    }
    let after = ctx.api.get("/v1/identity", victim.token()).await?;
    after.expect_error(401)?;
    // The first session of the identity must be unaffected.
    crate::ctx::identity_of(&ctx.api, &identity.session.access_token).await?;
    Ok("revoked token refused; other sessions unaffected".to_string())
}
