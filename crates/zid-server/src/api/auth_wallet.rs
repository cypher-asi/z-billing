//! Wallet sign-in (Sign-In with Ethereum, EIP-4361).
//!
//! 1. `POST /v1/auth/wallet/nonce` with the address returns a single-use
//!    nonce and the message to sign.
//! 2. `POST /v1/auth/login/wallet` with that message and the wallet's
//!    signature returns a session.

use axum::{extract::State, response::Json};
use std::sync::Arc;
use zid_methods::WalletNoncePurpose;

use crate::error::{ApiError, MapServiceErr};
use crate::state::AppState;

use super::auth::LoginResponse;
use super::helpers::create_login_session;
use super::wallet_proof::{issue_nonce, SignedWalletMessage, WalletNonceBody, WalletNonceResponse};

/// POST /v1/auth/wallet/nonce
pub async fn wallet_sign_in_nonce(
    State(state): State<Arc<AppState>>,
    Json(body): Json<WalletNonceBody>,
) -> Result<Json<WalletNonceResponse>, ApiError> {
    issue_nonce(&state, body, WalletNoncePurpose::SignIn, None).await
}

/// POST /v1/auth/login/wallet
pub async fn login_wallet(
    State(state): State<Arc<AppState>>,
    ctx: crate::request_context::RequestContext,
    Json(req): Json<SignedWalletMessage>,
) -> Result<Json<LoginResponse>, ApiError> {
    let proof = req.into_proof()?;
    let auth_result = state
        .auth_service
        .sign_in_with_wallet(proof, ctx.ip_address.clone(), ctx.user_agent.clone())
        .await
        .map_svc_err()?;
    Ok(Json(create_login_session(&state, &auth_result).await?))
}
