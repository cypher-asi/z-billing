//! `email_credentials_by_identity`: the addresses attached to an identity.
//!
//! Rows are keyed `(identity_id, entry_id)` with the address sealed in the
//! value, so keys carry no address and a prefix scan reads one identity.
//! Every address attached from settings gets a row, written in the batch
//! that claims it. Sign-up addresses are found through the email link.

use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::column_families::CF_EMAIL_CREDENTIALS_BY_IDENTITY;
use zid_storage::{traits::BatchExt, Batch, Storage};

use super::AuthMethodsService;
use crate::errors::*;

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// The identity's rows: (stored key, address).
    pub(super) async fn attached_email_rows(
        &self,
        identity_id: Uuid,
    ) -> Result<Vec<(Vec<u8>, String)>> {
        Ok(self
            .storage
            .get_by_prefix(CF_EMAIL_CREDENTIALS_BY_IDENTITY, &identity_id)
            .await?)
    }
}

/// Stage a row recording that `email` is attached to `identity_id`.
pub(super) fn stage_attached_email(
    batch: &mut dyn Batch,
    identity_id: Uuid,
    email: &str,
) -> Result<()> {
    let key = (identity_id, Uuid::new_v4());
    batch.put(CF_EMAIL_CREDENTIALS_BY_IDENTITY, &key, &email.to_string())?;
    Ok(())
}
