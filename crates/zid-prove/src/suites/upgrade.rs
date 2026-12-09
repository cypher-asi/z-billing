//! Managed-to-self-custody upgrade: a managed (wallet) identity, freshly
//! signed in, upgrades; afterwards only its new key signs in and acts.

use anyhow::{bail, Result};

use crate::api::{field, short};
use crate::ctx::{identity_of, machine_session, Ctx, Session};
use crate::keys::{now, Machine, SelfCustody};
use crate::suites::self_custody::expect_tier;
use crate::suites::wallet::managed_sign_up;
use crate::wallet::Wallet;

const UPGRADE: &str = "/v1/identity/upgrade";

pub async fn run(ctx: &mut Ctx) {
    ctx.report
        .section("Upgrade: managed identity to self-custody");
    let signed_up = ctx.report.keep(
        "Wallet sign-up gives a managed identity and a fresh session",
        sign_up(ctx).await,
    );
    let Some((keys, managed)) = signed_up else {
        return;
    };
    let offered = offered(ctx, &managed).await;
    ctx.report
        .check("GET /v1/identity/tier offers the upgrade", offered);
    let upgraded = upgrade(ctx, &keys, &managed).await;
    if !ctx.report.check(
        "POST /v1/identity/upgrade hands the identity to the new key",
        upgraded,
    ) {
        return;
    }
    let session = ctx.report.keep(
        "The new self-custody machine signs in (challenge-response)",
        sign_in(ctx, &keys).await,
    );
    let Some(session) = session else {
        return;
    };
    let acts = act(ctx, &keys, &session).await;
    ctx.report.check(
        "The new identity key enrolls another machine, which signs in",
        acts,
    );
    let again = again(ctx, &managed).await;
    ctx.report.check(
        "A second upgrade is refused (409 ALREADY_SELF_SOVEREIGN)",
        again,
    );
}

async fn sign_up(ctx: &Ctx) -> Result<((SelfCustody, Session), String)> {
    let (identity_id, session) = managed_sign_up(ctx, &Wallet::generate()).await?;
    let keys = SelfCustody::for_identity(identity_id.parse()?, &ctx.label())?;
    Ok(((keys, session), format!("identity {identity_id}")))
}

async fn offered(ctx: &Ctx, managed: &Session) -> Result<String> {
    let body = ctx
        .api
        .get("/v1/identity/tier", managed.token())
        .await?
        .expect(200)?;
    if body["tier"] != "managed" || body["can_upgrade"] != true {
        bail!("upgrade not offered: {}", short(&body));
    }
    Ok(short(&body))
}

async fn upgrade(ctx: &Ctx, keys: &SelfCustody, managed: &Session) -> Result<String> {
    let body = keys.upgrade_body(now())?;
    let reply = ctx
        .api
        .post(UPGRADE, managed.token(), &body)
        .await?
        .expect(200)?;
    let new_key = hex::encode(&keys.identity_public_key);
    if reply["tier"] != "self_sovereign" || field(&reply, "identity_signing_public_key")? != new_key
    {
        bail!("unexpected upgrade reply: {}", short(&reply));
    }
    Ok(format!(
        "machine {}, managed key retired",
        field(&reply, "machine_id")?
    ))
}

async fn sign_in(ctx: &Ctx, keys: &SelfCustody) -> Result<(Session, String)> {
    let session = machine_session(&ctx.api, &keys.machine).await?;
    let me = identity_of(&ctx.api, &session.access_token).await?;
    if field(&me, "identity_signing_public_key")? != hex::encode(&keys.identity_public_key) {
        bail!("identity still has another key: {}", short(&me));
    }
    expect_tier(ctx, &session, "self_sovereign").await?;
    let detail = format!("session {}, tier self_sovereign", session.session_id);
    Ok((session, detail))
}

async fn act(ctx: &Ctx, keys: &SelfCustody, session: &Session) -> Result<String> {
    let machine = Machine::generate(&keys.identity_id, &ctx.label())?;
    let body = keys.enrollment_body(&machine, now())?;
    ctx.api
        .post("/v1/machines/enroll", session.token(), &body)
        .await?
        .expect(200)?;
    let second = machine_session(&ctx.api, &machine).await?;
    Ok(format!("machine {}", second.machine_id))
}

/// The managed session is still fresh, so only the tier refuses this.
async fn again(ctx: &Ctx, managed: &Session) -> Result<String> {
    let identity_id = identity_of(&ctx.api, &managed.access_token).await?;
    let keys = SelfCustody::for_identity(field(&identity_id, "identity_id")?.parse()?, "again")?;
    let reply = ctx
        .api
        .post(UPGRADE, managed.token(), &keys.upgrade_body(now())?)
        .await?;
    if reply.error_code() != "ALREADY_SELF_SOVEREIGN" {
        bail!(
            "expected ALREADY_SELF_SOVEREIGN, got {}",
            short(&reply.body)
        );
    }
    reply.expect_error(409)
}
