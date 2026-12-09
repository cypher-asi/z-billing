//! Self-custody identity: client-side key generation, registration, machine
//! login, offline token verification and introspection.

use anyhow::{bail, Result};
use serde_json::json;

use crate::api::{field, short};
use crate::ctx::{identity_of, machine_session, Ctx, Session};
use crate::jwt;
use crate::keys::{now, Machine, SelfCustody};

/// A registered self-custody identity and its first machine's session.
pub struct SelfCustodyRun {
    pub keys: SelfCustody,
    pub session: Session,
}

pub async fn run(ctx: &mut Ctx) -> Option<SelfCustodyRun> {
    ctx.report
        .section("Self-custody identity (keys generated on the client)");
    let label = ctx.label();
    let keys = ctx.report.keep(
        "Generate Neural Key, identity key and machine key",
        generate(&label),
    )?;
    let forged = forged_creation(ctx, &keys).await;
    ctx.report.check(
        "POST /v1/identity rejects a signature from the wrong key",
        forged,
    );
    let created = create(ctx, &keys).await;
    if !ctx
        .report
        .check("POST /v1/identity registers the identity", created)
    {
        return None;
    }
    let wrong = wrong_machine_login(ctx, &keys).await;
    ctx.report.check(
        "Machine login rejects a challenge signed by another key",
        wrong,
    );
    let session = ctx.report.keep(
        "Machine login (challenge-response) issues tokens",
        login(ctx, &keys).await,
    )?;
    let me = whoami(ctx, &keys, &session).await;
    ctx.report.check(
        "GET /v1/identity returns the identity and its public key",
        me,
    );
    let by_id = by_id(ctx, &keys, &session).await;
    ctx.report.check("GET /v1/identity/:id", by_id);
    let offline = offline_verify(ctx, &keys, &session);
    ctx.report
        .check("Access token verifies offline against the JWKS", offline);
    let introspect = introspect(ctx, &keys, &session).await;
    ctx.report.check(
        "POST /v1/auth/introspect reports the token active",
        introspect,
    );
    let tier = tier(ctx, &session).await;
    ctx.report
        .check("GET /v1/identity/tier is self_sovereign", tier);
    Some(SelfCustodyRun { keys, session })
}

fn generate(label: &str) -> Result<(SelfCustody, String)> {
    let keys = SelfCustody::generate(label)?;
    let detail = format!(
        "identity {} (ML-DSA-87 public key {} B), machine {} (public key {} B)",
        keys.identity_id,
        keys.identity_public_key.len(),
        keys.machine.machine_id,
        keys.machine.public_key().len()
    );
    Ok((keys, detail))
}

async fn forged_creation(ctx: &Ctx, keys: &SelfCustody) -> Result<String> {
    let mut body = keys.creation_body(&ctx.label(), now())?;
    let other = SelfCustody::generate("zauth-proof forged")?;
    let forged = other.creation_body(&ctx.label(), now())?;
    body["authorization_signature"] = forged["authorization_signature"].clone();
    ctx.api
        .post("/v1/identity", None, &body)
        .await?
        .expect_error(400)
}

async fn create(ctx: &Ctx, keys: &SelfCustody) -> Result<String> {
    let body = keys.creation_body(&ctx.label(), now())?;
    let reply = ctx
        .api
        .post("/v1/identity", None, &body)
        .await?
        .expect(200)?;
    if field(&reply, "identity_id")? != keys.identity_id.to_string() {
        bail!("server returned another identity: {}", short(&reply));
    }
    Ok(format!(
        "identity {}, personal namespace {}",
        keys.identity_id,
        field(&reply, "namespace_id")?
    ))
}

async fn wrong_machine_login(ctx: &Ctx, keys: &SelfCustody) -> Result<String> {
    let impostor = Machine::generate(&keys.identity_id, "zauth-proof impostor")?;
    match crate::ctx::login_machine(&ctx.api, keys.machine.machine_id, &impostor).await {
        Ok(_) => bail!("login succeeded with the wrong key"),
        Err(error) => Ok(format!("{error:#}")),
    }
}

async fn login(ctx: &Ctx, keys: &SelfCustody) -> Result<(Session, String)> {
    let session = machine_session(&ctx.api, &keys.machine).await?;
    if session.machine_id != keys.machine.machine_id.to_string() {
        bail!("session is for machine {}", session.machine_id);
    }
    let detail = format!("session {}", session.session_id);
    Ok((session, detail))
}

async fn whoami(ctx: &Ctx, keys: &SelfCustody, session: &Session) -> Result<String> {
    let body = identity_of(&ctx.api, &session.access_token).await?;
    if field(&body, "identity_id")? != keys.identity_id.to_string() {
        bail!("token belongs to {}", short(&body));
    }
    if field(&body, "identity_signing_public_key")? != hex::encode(&keys.identity_public_key) {
        bail!("server stored a different identity public key");
    }
    Ok(format!("status {}", field(&body, "status")?))
}

async fn by_id(ctx: &Ctx, keys: &SelfCustody, session: &Session) -> Result<String> {
    let path = format!("/v1/identity/{}", keys.identity_id);
    let body = ctx.api.get(&path, session.token()).await?.expect(200)?;
    Ok(format!("created_at {}", field(&body, "created_at")?))
}

/// Another identity's id must answer like an unknown one: GET
/// /v1/identity/:id serves only the caller's own identity.
pub async fn other_identity_hidden(
    ctx: &Ctx,
    caller: &Session,
    other_identity_id: &str,
) -> Result<String> {
    let path = format!("/v1/identity/{other_identity_id}");
    let other = ctx
        .api
        .get(&path, caller.token())
        .await?
        .expect_error(404)?;
    let unknown = format!("/v1/identity/{}", uuid::Uuid::new_v4());
    ctx.api
        .get(&unknown, caller.token())
        .await?
        .expect_error(404)?;
    Ok(format!("{other}, same as an unknown id"))
}

fn offline_verify(ctx: &Ctx, keys: &SelfCustody, session: &Session) -> Result<String> {
    let Some(jwks) = &ctx.jwks else {
        bail!("JWKS unavailable (see the JWKS step)");
    };
    let claims = jwt::verify(&session.access_token, jwks)?;
    if field(&claims, "sub")? != keys.identity_id.to_string() {
        bail!("sub claim is {}", claims["sub"]);
    }
    Ok(format!(
        "iss {}, aud {}, capabilities {}",
        claims["iss"], claims["aud"], claims["capabilities"]
    ))
}

async fn introspect(ctx: &Ctx, keys: &SelfCustody, session: &Session) -> Result<String> {
    let body = json!({ "token": session.access_token, "operation_type": "sign" });
    let reply = ctx
        .api
        .post("/v1/auth/introspect", session.token(), &body)
        .await?
        .expect(200)?;
    if reply["active"] != true || field(&reply, "identity_id")? != keys.identity_id.to_string() {
        bail!("introspection: {}", short(&reply));
    }
    Ok(format!("active, capabilities {}", reply["capabilities"]))
}

/// `GET /v1/identity/tier`; errors unless the tier is `expected`.
pub async fn expect_tier(ctx: &Ctx, session: &Session, expected: &str) -> Result<String> {
    let body = ctx
        .api
        .get("/v1/identity/tier", session.token())
        .await?
        .expect(200)?;
    if body["tier"] != expected {
        bail!("tier is {}, expected {expected}", body["tier"]);
    }
    Ok(short(&body))
}

async fn tier(ctx: &Ctx, session: &Session) -> Result<String> {
    expect_tier(ctx, session, "self_sovereign").await
}
