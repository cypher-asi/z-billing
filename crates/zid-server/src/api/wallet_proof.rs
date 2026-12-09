//! Request and response shapes shared by the wallet sign-in, sign-up and
//! link endpoints. Each flow first asks for a nonce, then posts the EIP-4361
//! message the wallet signed (see `zid_methods::wallet_auth`).

use axum::response::Json;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;
use zid_methods::siwe::format_time;
use zid_methods::{WalletNonceChallenge, WalletNoncePurpose, WalletNonceRequest, WalletProof};

use crate::api::identity_creation::helpers::parse_wallet_type;
use crate::error::{map_service_error, ApiError};
use crate::state::AppState;

/// Longest signed message accepted; issued messages are about 400 bytes.
const MAX_MESSAGE_BYTES: usize = 4096;

/// Chain ID as a JSON number (`1`) or string (`"1"`, `"mainnet"`).
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum ChainIdInput {
    Number(u64),
    Text(String),
}

/// Body of the nonce endpoints.
#[derive(Debug, Deserialize)]
pub struct WalletNonceBody {
    /// Address that will sign
    pub address: String,
    /// ethereum (default), polygon, arbitrum, base or solana
    #[serde(default)]
    pub wallet_type: Option<String>,
    /// Chain ID; the server's default chain when absent
    #[serde(default)]
    pub chain_id: Option<ChainIdInput>,
}

/// A nonce and the EIP-4361 message to sign with it.
#[derive(Debug, Serialize)]
pub struct WalletNonceResponse {
    pub nonce: String,
    /// The exact text to pass to the wallet (`personal_sign` for EVM)
    pub message: String,
    pub domain: String,
    pub uri: String,
    /// Address as it appears in the message (EIP-55 checksummed for EVM)
    pub address: String,
    pub chain_id: String,
    /// RFC 3339
    pub issued_at: String,
    /// RFC 3339; the nonce is refused after this
    pub expiration_time: Option<String>,
}

/// A signed EIP-4361 message: the proof of wallet ownership.
#[derive(Debug, Deserialize)]
pub struct SignedWalletMessage {
    /// The exact message that was signed
    pub message: String,
    /// Hex signature, `0x` prefix optional (65 bytes EVM, 64 bytes Solana)
    pub signature: String,
}

impl SignedWalletMessage {
    /// Decode into the service's proof type.
    pub fn into_proof(self) -> Result<WalletProof, ApiError> {
        if self.message.len() > MAX_MESSAGE_BYTES {
            return Err(ApiError::InvalidRequest(
                "Signed message is too long".to_string(),
            ));
        }
        let hex_signature = self.signature.strip_prefix("0x").unwrap_or(&self.signature);
        let signature = hex::decode(hex_signature)
            .map_err(|_| ApiError::InvalidRequest("Signature must be hex".to_string()))?;
        Ok(WalletProof {
            message: self.message,
            signature,
        })
    }
}

/// Issue a nonce for `purpose` (and `identity_id` when linking).
pub async fn issue_nonce(
    state: &Arc<AppState>,
    body: WalletNonceBody,
    purpose: WalletNoncePurpose,
    identity_id: Option<Uuid>,
) -> Result<Json<WalletNonceResponse>, ApiError> {
    let wallet_type = match body.wallet_type.as_deref() {
        Some(raw) => parse_wallet_type(raw)?,
        None => zid_methods::WalletType::Ethereum,
    };
    let chain_id = body.chain_id.map(|chain| match chain {
        ChainIdInput::Number(id) => id.to_string(),
        ChainIdInput::Text(text) => text,
    });
    let request = WalletNonceRequest {
        purpose,
        wallet_type,
        address: body.address,
        chain_id,
        identity_id,
    };
    let challenge = state
        .auth_service
        .issue_wallet_nonce(request)
        .await
        .map_err(|e| map_service_error(anyhow::anyhow!(e)))?;
    Ok(Json(nonce_response(challenge)))
}

fn nonce_response(challenge: WalletNonceChallenge) -> WalletNonceResponse {
    let fields = challenge.fields;
    WalletNonceResponse {
        nonce: challenge.nonce,
        message: challenge.message,
        domain: fields.domain,
        uri: fields.uri,
        address: fields.address,
        chain_id: fields.chain_id,
        issued_at: format_time(&fields.issued_at),
        expiration_time: fields.expiration_time.as_ref().map(format_time),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed(signature: &str) -> SignedWalletMessage {
        SignedWalletMessage {
            message: "m".to_string(),
            signature: signature.to_string(),
        }
    }

    #[test]
    fn signature_accepts_optional_0x_prefix() {
        assert_eq!(
            signed("0xabcd").into_proof().unwrap().signature,
            [0xab, 0xcd]
        );
        assert_eq!(signed("abcd").into_proof().unwrap().signature, [0xab, 0xcd]);
        assert!(signed("0xzz").into_proof().is_err());
    }

    #[test]
    fn oversized_message_is_rejected() {
        let proof = SignedWalletMessage {
            message: "x".repeat(MAX_MESSAGE_BYTES + 1),
            signature: "00".to_string(),
        };
        assert!(proof.into_proof().is_err());
    }

    #[test]
    fn chain_id_accepts_numbers_and_strings() {
        let body: WalletNonceBody =
            serde_json::from_str(r#"{"address":"0x1","chain_id":8453}"#).unwrap();
        assert!(matches!(body.chain_id, Some(ChainIdInput::Number(8453))));
        let body: WalletNonceBody =
            serde_json::from_str(r#"{"address":"0x1","chain_id":"mainnet"}"#).unwrap();
        assert!(matches!(body.chain_id, Some(ChainIdInput::Text(ref t)) if t == "mainnet"));
    }
}
