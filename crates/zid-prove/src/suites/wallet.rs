//! Wallet sign-up and sign-in with an EVM wallet (EIP-191 signatures).

use anyhow::{bail, Result};
use serde_json::json;

use crate::api::{field, short};
use crate::ctx::{Ctx, Session};
use crate::keys::now;
use crate::wallet::Wallet;

pub async fn run(ctx: &mut Ctx) {
    ctx.report.section("Wallet identity (EVM)");
    let wallet = Wallet::generate();
    let identity_id = ctx.report.keep(
        "POST /v1/identity/wallet/challenge+verify creates an identity and signs in",
        sign_up(ctx, &wallet).await,
    );
    let Some(identity_id) = identity_id else {
        return;
    };
    let impostor = impostor_login(ctx, &wallet).await;
    ctx.report.check(
        "Wallet login refuses a signature from another wallet",
        impostor,
    );
    let login = login(ctx, &wallet, &identity_id).await;
    ctx.report.check(
        "POST /v1/auth/login/wallet signs in to the same identity",
        login,
    );
}

async fn sign_up(ctx: &Ctx, wallet: &Wallet) -> Result<(String, String)> {
    let challenge = ctx
        .api
        .post(
            "/v1/identity/wallet/challenge",
            None,
            &json!({ "wallet_type": "ethereum", "address": wallet.address }),
        )
        .await?
        .expect(200)?;
    let message = field(&challenge, "message_to_sign")?;
    let body = json!({
        "challenge_id": field(&challenge, "challenge_id")?,
        "wallet_type": "ethereum",
        "address": wallet.address,
        "signature": wallet.sign(&message)?,
        "namespace_name": ctx.label(),
    });
    let reply = ctx
        .api
        .post("/v1/identity/wallet/verify", None, &body)
        .await?
        .expect(200)?;
    Session::from_response(&reply)?;
    if reply["tier"] != "managed" {
        bail!("unexpected wallet sign-up: {}", short(&reply));
    }
    let identity_id = field(&reply, "identity_id")?;
    let detail = format!("identity {identity_id} for {}", wallet.address);
    Ok((identity_id, detail))
}

fn login_message(wallet: &Wallet) -> String {
    format!(
        "Sign in to zid\nTimestamp: {}\nWallet: {}",
        now(),
        wallet.address
    )
}

async fn impostor_login(ctx: &Ctx, wallet: &Wallet) -> Result<String> {
    let message = login_message(wallet);
    let body = json!({
        "wallet_address": wallet.address,
        "message": message,
        "signature": Wallet::generate().sign(&message)?,
    });
    ctx.api
        .post("/v1/auth/login/wallet", None, &body)
        .await?
        .expect_error(400)
}

async fn login(ctx: &Ctx, wallet: &Wallet, identity_id: &str) -> Result<String> {
    let message = login_message(wallet);
    let body = json!({
        "wallet_address": wallet.address,
        "message": message,
        "signature": wallet.sign(&message)?,
    });
    let reply = ctx
        .api
        .post("/v1/auth/login/wallet", None, &body)
        .await?
        .expect(200)?;
    let session = Session::from_response(&reply)?;
    let me = crate::ctx::identity_of(&ctx.api, &session.access_token).await?;
    if field(&me, "identity_id")? != identity_id {
        bail!("wallet login reached another identity: {}", short(&me));
    }
    Ok(format!("session {}", session.session_id))
}
