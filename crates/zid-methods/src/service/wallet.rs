//! Wallet sign-in, linking and revocation.
//!
//! Every path that trusts a wallet address first proves ownership with a
//! signed EIP-4361 message over a server-issued nonce (see
//! [`crate::wallet_auth`] and `service::wallet_nonce`).

use crate::wallet_auth::{ExpectedProof, VerifiedWallet, WalletNoncePurpose, WalletProof};
use crate::{errors::*, types::*};
use tracing::{info, warn};
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::{IdentityCore, IdentityStatus};
use zid_policy::{Operation, PolicyContext, PolicyEngine, Verdict};
use zid_storage::column_families::CF_AUTH_LINKS_BY_METHOD;
use zid_storage::{traits::BatchExt, Storage, StorageError};

use super::{AuthMethodsService, CF_WALLET_CREDENTIALS, CF_WALLET_CREDENTIALS_BY_IDENTITY};

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Sign in with a wallet: `proof` must be a message signed over a
    /// sign-in nonce by a wallet linked to an identity.
    pub async fn sign_in_with_wallet(
        &self,
        proof: WalletProof,
        ip_address: String,
        user_agent: String,
    ) -> Result<AuthResult> {
        let expected = ExpectedProof {
            purpose: WalletNoncePurpose::SignIn,
            identity_id: None,
        };
        let wallet = self.verify_wallet_proof(&proof, expected).await?;
        self.authenticate_verified_wallet(&wallet.address, ip_address, user_agent)
            .await
    }

    /// Link a wallet to `identity_id`: `proof` must be a message signed over
    /// a link nonce issued to that identity.
    pub async fn link_wallet(
        &self,
        identity_id: Uuid,
        proof: WalletProof,
    ) -> Result<VerifiedWallet> {
        let expected = ExpectedProof {
            purpose: WalletNoncePurpose::Link,
            identity_id: Some(identity_id),
        };
        let wallet = self.verify_wallet_proof(&proof, expected).await?;
        self.identity_core.get_identity(identity_id).await?;
        self.ensure_wallet_unlinked(wallet.wallet_type, &wallet.address)
            .await?;
        self.store_wallet_credential(identity_id, &wallet).await?;
        info!("Wallet credential linked for identity {}", identity_id);
        Ok(wallet)
    }

    /// Fail if the wallet is already linked to any identity, through either
    /// the wallet credential or the auth-link index.
    pub(super) async fn ensure_wallet_unlinked(
        &self,
        wallet_type: WalletType,
        address: &str,
    ) -> Result<()> {
        let method_key = format!("{}:{}", wallet_type.to_auth_method_type().as_str(), address);
        let linked = self.storage.exists(CF_WALLET_CREDENTIALS, &address).await?
            || self
                .storage
                .exists(CF_AUTH_LINKS_BY_METHOD, &method_key)
                .await?;
        if linked {
            return Err(AuthMethodsError::Other(
                "Wallet already linked to an identity".to_string(),
            ));
        }
        Ok(())
    }

    /// Store the credential and its identity index in one batch, so neither
    /// exists without the other. Two concurrent links of one wallet cannot
    /// both succeed: the credential insert is atomic.
    pub(super) async fn store_wallet_credential(
        &self,
        identity_id: Uuid,
        wallet: &VerifiedWallet,
    ) -> Result<()> {
        let credential = new_wallet_credential(identity_id, wallet);
        let mut batch = self.storage.batch();
        batch.insert(CF_WALLET_CREDENTIALS, &wallet.address, &credential)?;
        let identity_index_key = wallet_index_key(identity_id, &wallet.address);
        batch.put(CF_WALLET_CREDENTIALS_BY_IDENTITY, &identity_index_key, &())?;
        match batch.commit().await {
            Ok(()) => Ok(()),
            Err(StorageError::AlreadyExists) => Err(AuthMethodsError::Other(
                "Wallet already linked to an identity".to_string(),
            )),
            Err(e) => Err(e.into()),
        }
    }

    /// Log in the identity a proven wallet is linked to. Callers must have
    /// verified ownership of `wallet_address` first.
    async fn authenticate_verified_wallet(
        &self,
        wallet_address: &str,
        ip_address: String,
        user_agent: String,
    ) -> Result<AuthResult> {
        let credential = self.get_wallet_credential(wallet_address).await?;
        let identity = self
            .check_wallet_identity_status(credential.identity_id)
            .await?;
        let machine_id = self.create_virtual_machine(credential.identity_id).await?;
        let auth_result = self
            .evaluate_wallet_auth_policy(
                credential.identity_id,
                identity.identity_id,
                machine_id,
                ip_address,
                user_agent,
            )
            .await?;
        self.update_wallet_credential_usage(wallet_address, &credential)
            .await?;
        info!(
            "Wallet authentication successful for identity {}",
            credential.identity_id
        );
        Ok(auth_result)
    }

    /// The credential of a wallet to sign in with. It must be listed (have
    /// its identity index row): an unlisted credential, such as one a sign-in
    /// wrote back over a removal before writes were conditional, cannot be
    /// seen or removed by its owner, so it must not sign in either.
    pub(super) async fn get_wallet_credential(
        &self,
        wallet_address: &str,
    ) -> Result<WalletCredential> {
        let credential: WalletCredential = self
            .storage
            .get(CF_WALLET_CREDENTIALS, &wallet_address)
            .await?
            .ok_or_else(|| {
                AuthMethodsError::Other("Wallet not linked to any identity".to_string())
            })?;

        if credential.revoked {
            return Err(AuthMethodsError::WalletCredentialRevoked);
        }
        let index_key = wallet_index_key(credential.identity_id, wallet_address);
        if !self
            .storage
            .exists(CF_WALLET_CREDENTIALS_BY_IDENTITY, &index_key)
            .await?
        {
            warn!(identity_id = %credential.identity_id, "Refused sign-in with an unlisted wallet credential");
            return Err(AuthMethodsError::WalletCredentialRevoked);
        }
        Ok(credential)
    }

    async fn check_wallet_identity_status(
        &self,
        identity_id: Uuid,
    ) -> Result<zid_identity_core::Identity> {
        let identity = self.identity_core.get_identity(identity_id).await?;
        if identity.status == IdentityStatus::Frozen {
            return Err(AuthMethodsError::IdentityFrozen {
                identity_id,
                reason: identity.frozen_reason,
            });
        }
        Ok(identity)
    }

    async fn evaluate_wallet_auth_policy(
        &self,
        identity_id: Uuid,
        namespace_id: Uuid,
        machine_id: Uuid,
        ip_address: String,
        user_agent: String,
    ) -> Result<AuthResult> {
        let reputation_score = self.policy.get_reputation(identity_id).await.unwrap_or(50);
        let decision = self
            .policy
            .evaluate(PolicyContext {
                identity_id,
                machine_id: Some(machine_id),
                namespace_id,
                auth_method: zid_policy::AuthMethod::EvmWallet,
                operation: Operation::Login,
                resource: None,
                ip_address,
                user_agent,
                timestamp: current_timestamp(),
                reputation_score,
                recent_failed_attempts: 0,
                // Entity states checked separately in auth flow
                identity_status: None,
                machine_revoked: None,
                machine_capabilities: None,
                namespace_active: None,
            })
            .await?;

        if decision.verdict != Verdict::Allow {
            return Err(AuthMethodsError::PolicyDenied(decision.reason));
        }
        self.policy
            .record_attempt(identity_id, Operation::Login, true)
            .await?;

        Ok(AuthResult {
            identity_id,
            machine_id,
            namespace_id,
            auth_method: AuthMethod::EvmWallet,
            warning: Some("Consider enrolling a real device for enhanced security".to_string()),
        })
    }

    /// Record a sign-in on `read`, the credential as read at its start.
    ///
    /// The write is a compare-and-swap: a plain write would bring back a
    /// credential removed in between, without its index row, so unlisted and
    /// unremovable yet able to sign in. Losing to a concurrent sign-in of the
    /// same credential is fine; if the credential is gone or replaced, the
    /// sign-in fails and nothing is written.
    pub(super) async fn update_wallet_credential_usage(
        &self,
        wallet_address: &str,
        read: &WalletCredential,
    ) -> Result<()> {
        let mut used = read.clone();
        used.last_used_at = current_timestamp();
        if self
            .storage
            .compare_and_swap(CF_WALLET_CREDENTIALS, &wallet_address, read, &used)
            .await?
        {
            return Ok(());
        }
        let current: Option<WalletCredential> = self
            .storage
            .get(CF_WALLET_CREDENTIALS, &wallet_address)
            .await?;
        if current.is_some_and(|current| is_same_credential(&current, read)) {
            return Ok(());
        }
        Err(AuthMethodsError::Other(
            "Wallet not linked to any identity".to_string(),
        ))
    }
}

/// Whether `current` is still the credential `read` was, not revoked.
fn is_same_credential(current: &WalletCredential, read: &WalletCredential) -> bool {
    current.identity_id == read.identity_id
        && current.created_at == read.created_at
        && !current.revoked
}

/// Key of a wallet's row in `wallet_credentials_by_identity`.
pub(super) fn wallet_index_key(identity_id: Uuid, address: &str) -> String {
    format!("{identity_id}:{address}")
}

/// A fresh, unrevoked credential for a proven wallet.
pub(super) fn new_wallet_credential(
    identity_id: Uuid,
    wallet: &VerifiedWallet,
) -> WalletCredential {
    let now = current_timestamp();
    WalletCredential {
        identity_id,
        wallet_type: wallet.wallet_type,
        wallet_address: wallet.address.clone(),
        public_key: solana_public_key(wallet),
        chain: wallet.wallet_type.as_str().to_string(),
        created_at: now,
        last_used_at: now,
        revoked: false,
        revoked_at: None,
    }
}

/// Solana addresses are the Ed25519 public key.
fn solana_public_key(wallet: &VerifiedWallet) -> Option<[u8; 32]> {
    if wallet.wallet_type != WalletType::Solana {
        return None;
    }
    let bytes = bs58::decode(&wallet.address).into_vec().ok()?;
    bytes.try_into().ok()
}
