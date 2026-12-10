//! How and when each sign-in method was verified (`sign_in_verifications`).
//!
//! Invariants:
//! - A row is staged in the batch that creates or verifies its method and
//!   deleted in the batch that removes it, so a method never has a row it
//!   did not earn, and a removed then re-linked method gets a new time.
//! - Keys name the method in stored form (lowercased email, wallet address
//!   as stored, OAuth API name), the same form [`CredentialRef`]s carry
//!   after `normalize_reference`.
//!
//! A verified method without a row was verified by a release that did not
//! record it: it lists with an unknown time and the proof its kind implies
//! ([`VerificationMethod::implied_by`]). No migration rewrites old records.

use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::column_families::CF_SIGN_IN_VERIFICATIONS;
use zid_storage::{traits::BatchExt, Batch, Storage};

use super::AuthMethodsService;
use crate::credentials::{CredentialRef, MethodVerification, VerificationMethod};
use crate::errors::Result;

/// Key of `method`'s row for `identity_id`.
pub(crate) fn verification_key(identity_id: Uuid, method: &CredentialRef) -> String {
    format!(
        "{identity_id}:{}:{}",
        method.credential_type.as_str(),
        method.identifier
    )
}

/// A verification of the given kind, made now.
fn verified_now(how: VerificationMethod) -> MethodVerification {
    MethodVerification {
        method: how,
        verified_at: current_timestamp(),
    }
}

/// Stage the row saying `method` was just verified by `how`.
pub(crate) fn stage_verification(
    batch: &mut dyn Batch,
    identity_id: Uuid,
    method: &CredentialRef,
    how: VerificationMethod,
) -> Result<()> {
    let key = verification_key(identity_id, method);
    batch.put(CF_SIGN_IN_VERIFICATIONS, &key, &verified_now(how))?;
    Ok(())
}

/// Stage the removal of `method`'s row.
pub(crate) fn stage_verification_removal(
    batch: &mut dyn Batch,
    identity_id: Uuid,
    method: &CredentialRef,
) -> Result<()> {
    let key = verification_key(identity_id, method);
    batch.delete(CF_SIGN_IN_VERIFICATIONS, &key)?;
    Ok(())
}

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Record that an existing method was just verified by `how`.
    pub(super) async fn record_verification(
        &self,
        identity_id: Uuid,
        method: &CredentialRef,
        how: VerificationMethod,
    ) -> Result<()> {
        let key = verification_key(identity_id, method);
        self.storage
            .put(CF_SIGN_IN_VERIFICATIONS, &key, &verified_now(how))
            .await?;
        Ok(())
    }

    /// The recorded verification of `method`, if any.
    pub(super) async fn verification_of(
        &self,
        identity_id: Uuid,
        method: &CredentialRef,
    ) -> Result<Option<MethodVerification>> {
        let key = verification_key(identity_id, method);
        Ok(self.storage.get(CF_SIGN_IN_VERIFICATIONS, &key).await?)
    }
}
