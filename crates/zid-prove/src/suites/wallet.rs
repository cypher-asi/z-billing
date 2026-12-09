//! Wallet sign-up and sign-in with an EVM wallet (Sign-In with Ethereum).
//!
//! Each flow asks the server for a nonce and the EIP-4361 message to sign,
//! then posts that exact message with the wallet's EIP-191 signature.

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::api::{field, short};
use crate::ctx::{Ctx, Session};
use crate::suites::credentials;
use crate::wallet::Wallet;

const SIGN_UP_NONCE: &str = "/v1/identity/wallet/challenge";
const SIGN_UP_VERIFY: &str = "/v1/identity/wallet/verify";
const SIGN_IN_NONCE: &str = "/v1/auth/wallet/nonce";
const SIGN_IN: &str = "/v1/auth/login/wallet";

pub async fn run(ctx: &mut Ctx) {
    ctx.report.section("Wallet identity (EVM)");
    let wallet = Wallet::generate();
    let created = ctx.report.keep(
        "POST /v1/identity/wallet/challenge+verify creates an identity and signs in",
        sign_up(ctx, &wallet).await,
    );
    let Some((identity_id, session)) = created else {
        return;
    };
    let listed = credentials::lists_only(ctx, &session, "wallet", &wallet.address).await;
    ctx.report
        .check("GET /v1/credentials lists the sign-up wallet", listed);
    let kept = credentials::last_method_kept(ctx, &session, "wallet", &wallet.address).await;
    ctx.report.check(
        "DELETE /v1/credentials/wallet/:address refuses the only sign-in method (409)",
        kept,
    );
    let impostor = impostor_login(ctx, &wallet).await;
    ctx.report.check(
        "Wallet login refuses a signature from another wallet",
        impostor,
    );
    let signed = ctx.report.keep(
        "POST /v1/auth/wallet/nonce+login/wallet signs in to the same identity",
        login(ctx, &wallet, &identity_id).await,
    );
    let Some(signed) = signed else {
        return;
    };
    let replay = replayed_login(ctx, &signed).await;
    ctx.report
        .check("Wallet login refuses a replayed signed message", replay);
}

/// Ask `path` for a nonce for `wallet`; returns the message to sign.
async fn nonce_message(ctx: &Ctx, path: &str, wallet: &Wallet) -> Result<String> {
    let body = json!({ "wallet_type": "ethereum", "address": wallet.address });
    let reply = ctx.api.post(path, None, &body).await?.expect(200)?;
    field(&reply, "nonce")?;
    field(&reply, "message")
}

/// `message` signed by `signer`, as the server expects it.
fn signed_message(signer: &Wallet, message: &str) -> Result<Value> {
    Ok(json!({ "message": message, "signature": signer.sign(message)? }))
}

async fn sign_up(ctx: &Ctx, wallet: &Wallet) -> Result<((String, Session), String)> {
    let (identity_id, session) = managed_sign_up(ctx, wallet).await?;
    let detail = format!("identity {identity_id} for {}", wallet.address);
    Ok(((identity_id, session), detail))
}

/// A managed identity of a fresh wallet, for checks that need a second
/// identity (namespace member, admin target, cross-identity lookups).
pub async fn second_identity(ctx: &Ctx) -> Result<((String, Session), String)> {
    sign_up(ctx, &Wallet::generate()).await
}

/// Wallet sign-up: a managed identity and its freshly signed-in session.
pub async fn managed_sign_up(ctx: &Ctx, wallet: &Wallet) -> Result<(String, Session)> {
    let message = nonce_message(ctx, SIGN_UP_NONCE, wallet).await?;
    let mut body = signed_message(wallet, &message)?;
    body["namespace_name"] = json!(ctx.label());
    let reply = ctx
        .api
        .post(SIGN_UP_VERIFY, None, &body)
        .await?
        .expect(200)?;
    let session = Session::from_response(&reply)?;
    if reply["tier"] != "managed" {
        bail!("unexpected wallet sign-up: {}", short(&reply));
    }
    Ok((field(&reply, "identity_id")?, session))
}

async fn impostor_login(ctx: &Ctx, wallet: &Wallet) -> Result<String> {
    let message = nonce_message(ctx, SIGN_IN_NONCE, wallet).await?;
    let body = signed_message(&Wallet::generate(), &message)?;
    ctx.api.post(SIGN_IN, None, &body).await?.expect_error(400)
}

/// Sign in; returns the signed message that was accepted, for the replay check.
async fn login(ctx: &Ctx, wallet: &Wallet, identity_id: &str) -> Result<(Value, String)> {
    let message = nonce_message(ctx, SIGN_IN_NONCE, wallet).await?;
    let body = signed_message(wallet, &message)?;
    let reply = ctx.api.post(SIGN_IN, None, &body).await?.expect(200)?;
    let session = Session::from_response(&reply)?;
    let me = crate::ctx::identity_of(&ctx.api, &session.access_token).await?;
    if field(&me, "identity_id")? != identity_id {
        bail!("wallet login reached another identity: {}", short(&me));
    }
    Ok((body, format!("session {}", session.session_id)))
}

async fn replayed_login(ctx: &Ctx, signed: &Value) -> Result<String> {
    ctx.api.post(SIGN_IN, None, signed).await?.expect_error(400)
}
