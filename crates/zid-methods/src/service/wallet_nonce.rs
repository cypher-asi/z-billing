//! Issue and consume wallet sign-in nonces (see [`crate::wallet_auth`]).
//!
//! Records live in `CF_WALLET_NONCES` in the shared database, so a nonce
//! issued by one server instance can be verified by any other. A nonce is
//! consumed only after the message and signature pass every check, by
//! claiming `wallet:<nonce>` in `CF_USED_NONCES` with `put_if_absent`: on
//! Postgres that is a single `INSERT .. ON CONFLICT DO NOTHING`, so of two
//! concurrent uses exactly one wins. The record is deleted afterwards; if that
//! delete fails the claim still blocks reuse and cleanup removes both later.

use crate::errors::{AuthMethodsError, Result};
use crate::siwe::SiweMessage;
use crate::wallet::{normalize_wallet_address, verify_wallet_signature_typed};
use crate::wallet_auth::{
    check_message, issue_message, resolve_chain_id, ExpectedProof, VerifiedWallet,
    WalletNonceChallenge, WalletNoncePurpose, WalletNonceRecord, WalletNonceRequest, WalletProof,
};
use rand::RngCore;
use tracing::{info, warn};
use zid_crypto::current_timestamp;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::Storage;

use super::{AuthMethodsService, CF_USED_NONCES, CF_WALLET_NONCES};

/// Random bytes in a nonce (rendered as 32 hex characters).
const NONCE_BYTES: usize = 16;
/// Used-nonce claims outlive the nonce by this much, for cleanup.
const USED_NONCE_GRACE_SECS: u64 = 60;

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Issue a single-use nonce and the EIP-4361 message to sign with it.
    pub async fn issue_wallet_nonce(
        &self,
        request: WalletNonceRequest,
    ) -> Result<WalletNonceChallenge> {
        self.issue_wallet_nonce_at(request, current_timestamp())
            .await
    }

    pub(crate) async fn issue_wallet_nonce_at(
        &self,
        request: WalletNonceRequest,
        now: u64,
    ) -> Result<WalletNonceChallenge> {
        // Whether the wallet is linked is checked only when the signed proof
        // comes back: answering here would tell anyone which wallets have
        // accounts.
        let record = self.nonce_record(&request, now)?;
        let nonce = new_nonce();
        let fields = issue_message(&self.wallet_auth, &record, &nonce)?;
        if !self
            .storage
            .put_if_absent(CF_WALLET_NONCES, &nonce, &record)
            .await?
        {
            return Err(AuthMethodsError::Other("nonce collision".to_string()));
        }
        info!(purpose = ?record.purpose, "Issued wallet nonce");
        Ok(WalletNonceChallenge {
            message: fields.to_message_string(),
            nonce,
            fields,
        })
    }

    fn nonce_record(&self, request: &WalletNonceRequest, now: u64) -> Result<WalletNonceRecord> {
        let is_link = request.purpose == WalletNoncePurpose::Link;
        if is_link != request.identity_id.is_some() {
            return Err(AuthMethodsError::Other(
                "an identity is required for, and only for, wallet linking".to_string(),
            ));
        }
        let config = &self.wallet_auth;
        Ok(WalletNonceRecord {
            purpose: request.purpose,
            wallet_type: request.wallet_type,
            address: normalize_wallet_address(request.wallet_type, &request.address)?,
            chain_id: resolve_chain_id(config, request.wallet_type, request.chain_id.as_deref())?,
            identity_id: request.identity_id,
            issued_at: now,
            expires_at: now.saturating_add(config.nonce_ttl_secs),
        })
    }

    /// Verify a signed message and consume its nonce.
    pub(crate) async fn verify_wallet_proof(
        &self,
        proof: &WalletProof,
        expected: ExpectedProof,
    ) -> Result<VerifiedWallet> {
        self.verify_wallet_proof_at(proof, expected, current_timestamp())
            .await
    }

    pub(crate) async fn verify_wallet_proof_at(
        &self,
        proof: &WalletProof,
        expected: ExpectedProof,
        now: u64,
    ) -> Result<VerifiedWallet> {
        let message = SiweMessage::parse(&proof.message)?;
        let record: WalletNonceRecord = self
            .storage
            .get(CF_WALLET_NONCES, &message.nonce)
            .await?
            .ok_or(AuthMethodsError::WalletNonceInvalid)?;
        check_message(&self.wallet_auth, &expected, &record, &message, now)?;
        verify_wallet_signature_typed(
            record.wallet_type,
            &record.address,
            proof.message.as_bytes(),
            &proof.signature,
        )?;
        self.consume_wallet_nonce(&message.nonce, &record).await?;
        Ok(VerifiedWallet {
            wallet_type: record.wallet_type,
            address: record.address,
            chain_id: record.chain_id,
        })
    }

    async fn consume_wallet_nonce(&self, nonce: &str, record: &WalletNonceRecord) -> Result<()> {
        let claim = format!("wallet:{nonce}");
        let claim_expiry = record.expires_at.saturating_add(USED_NONCE_GRACE_SECS);
        if !self
            .storage
            .put_if_absent(CF_USED_NONCES, &claim, &claim_expiry)
            .await?
        {
            warn!("Wallet nonce replay rejected");
            return Err(AuthMethodsError::WalletNonceInvalid);
        }
        if let Err(error) = self.storage.delete(CF_WALLET_NONCES, &nonce).await {
            // The claim above already blocks reuse; cleanup removes the record.
            warn!(%error, "Failed to delete consumed wallet nonce");
        }
        Ok(())
    }

    /// Remove nonce records that expired before `current_time`.
    pub(super) async fn cleanup_expired_wallet_nonces(&self, current_time: u64) -> Result<usize> {
        let entries: Vec<(Vec<u8>, WalletNonceRecord)> =
            self.storage.scan_all(CF_WALLET_NONCES).await?;
        let mut batch = self.storage.batch();
        let mut removed = 0;
        for (key, record) in entries {
            if current_time > record.expires_at {
                batch.delete_raw(CF_WALLET_NONCES, key)?;
                removed += 1;
            }
        }
        if removed > 0 {
            batch.commit().await?;
        } else {
            batch.rollback();
        }
        Ok(removed)
    }
}

fn new_nonce() -> String {
    let mut bytes = [0u8; NONCE_BYTES];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}
