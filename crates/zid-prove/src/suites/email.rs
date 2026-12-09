//! Managed (service-custody) identity via email sign-up with OPAQUE, email
//! login, and the managed tier's upgrade gate.

use anyhow::{bail, Result};
use serde_json::json;
use zid_crypto::{canonicalize_upgrade_message, sign_as_identity, SignaturePurpose};

use crate::api::{field, short};
use crate::ctx::{Ctx, Session};
use crate::keys::SelfCustody;
use crate::opaque;
use crate::suites::credentials;
use crate::suites::self_custody::expect_tier;

/// Test password: meets the client-side policy (12+ chars, mixed classes).
pub const TEST_PASSWORD: &str = "Zauth-Proof-Test-Pw-2026!";

/// A managed identity created by email sign-up.
pub struct ManagedRun {
    pub identity_id: String,
    pub email: String,
    pub session: Session,
}

pub async fn run(ctx: &mut Ctx) -> Option<ManagedRun> {
    ctx.report
        .section("Email sign-up: managed identity (keys held by the service)");
    let email = ctx.test_email("signup");
    let managed = ctx.report.keep(
        "POST /v1/identity/email/register/init+finish creates an identity and signs in",
        sign_up(ctx, &email).await,
    )?;
    let duplicate = duplicate(ctx, &email).await;
    ctx.report
        .check("Signing up the same email again is refused", duplicate);
    let session = &managed.session;
    let listed = credentials::lists_only(ctx, session, "email", &email).await;
    ctx.report
        .check("GET /v1/credentials lists the sign-up email", listed);
    let kept = credentials::last_method_kept(ctx, session, "email", &email).await;
    ctx.report.check(
        "DELETE /v1/credentials/email/:email refuses the only sign-in method (409)",
        kept,
    );
    let tier = expect_tier(ctx, &managed.session, "managed").await;
    ctx.report.check("GET /v1/identity/tier is managed", tier);
    let unknown = unknown_email_init(ctx).await;
    ctx.report.check(
        "Email login init for an unregistered email answers normally",
        unknown,
    );
    let login = login(ctx, &managed).await;
    ctx.report.check(
        "POST /v1/auth/login/email/init+finish signs in (OPAQUE)",
        login,
    );
    let wrong = wrong_password(ctx, &email).await;
    ctx.report
        .check("Email login with a wrong password fails", wrong);
    let upgrade = upgrade_gate(ctx, &managed).await;
    ctx.report.check(
        "POST /v1/identity/upgrade is refused for an unverified sign-up (403 EMAIL_NOT_VERIFIED)",
        upgrade,
    );
    Some(managed)
}

async fn sign_up(ctx: &Ctx, email: &str) -> Result<(ManagedRun, String)> {
    let extra = json!({ "namespace_name": ctx.label() });
    let body = opaque::register(
        &ctx.api,
        "/v1/identity/email/register",
        None,
        email,
        TEST_PASSWORD,
        extra,
    )
    .await?;
    let session = Session::from_response(&body)?;
    if body["tier"] != "managed" || body["auth_method"] != "email" {
        bail!("unexpected sign-up response: {}", short(&body));
    }
    let run = ManagedRun {
        identity_id: field(&body, "identity_id")?,
        email: email.to_string(),
        session,
    };
    let detail = format!("identity {} ({email}), tokens issued", run.identity_id);
    Ok((run, detail))
}

async fn duplicate(ctx: &Ctx, email: &str) -> Result<String> {
    match opaque::register(
        &ctx.api,
        "/v1/identity/email/register",
        None,
        email,
        TEST_PASSWORD,
        json!({}),
    )
    .await
    {
        Ok(body) => bail!("duplicate sign-up accepted: {}", short(&body)),
        Err(error) => Ok(format!("{error:#}")),
    }
}

async fn login(ctx: &Ctx, managed: &ManagedRun) -> Result<String> {
    let body = opaque::login(&ctx.api, &managed.email, TEST_PASSWORD, None).await?;
    let session = Session::from_response(&body)?;
    let me = crate::ctx::identity_of(&ctx.api, &session.access_token).await?;
    if field(&me, "identity_id")? != managed.identity_id {
        bail!("logged into another identity: {}", short(&me));
    }
    Ok(format!("session {}", session.session_id))
}

async fn wrong_password(ctx: &Ctx, email: &str) -> Result<String> {
    match opaque::login(&ctx.api, email, "Wrong-Password-For-Proof-1!", None).await {
        Ok(_) => bail!("login succeeded with a wrong password"),
        // Only a real rejection counts: the client's OPAQUE finish fails
        // (wrong password detected) or the server answers 401.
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
/// so sign-in cannot be used to discover accounts. It also isolates the
/// request encoding from the stored-record handling of a known email.
async fn unknown_email_init(ctx: &Ctx) -> Result<String> {
    let email = ctx.test_email("nobody");
    opaque::login_init_only(&ctx.api, &email).await?;
    Ok("answered with a credential response (no account enumeration)".to_string())
}

/// A managed identity's key is derived by the server from SERVICE_MASTER_KEY,
/// so a client cannot produce the upgrade signature. A fresh sign-up has not
/// opened its verification link, so the server refuses before checking it.
async fn upgrade_gate(ctx: &Ctx, managed: &ManagedRun) -> Result<String> {
    let new_keys = SelfCustody::generate("zauth-proof upgrade")?;
    let identity_id: uuid::Uuid = managed.identity_id.parse()?;
    let commitment = zid_crypto::blake3_hash(new_keys.neural_key.as_bytes());
    let message =
        canonicalize_upgrade_message(&identity_id, &new_keys.identity_public_key, &commitment);
    let signature = sign_as_identity(
        &new_keys.identity_key,
        SignaturePurpose::IdentityUpgrade,
        &message,
    )?;
    let body = json!({
        "new_isk_public": hex::encode(&new_keys.identity_public_key),
        "commitment": hex::encode(commitment),
        "upgrade_signature": hex::encode(signature),
    });
    ctx.api
        .post("/v1/identity/upgrade", managed.session.token(), &body)
        .await?
        .expect_error(403)
}
