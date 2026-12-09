//! The per-identity sign-in settings row: the chosen primary method and the
//! lease taken while a method is removed.
//!
//! Every change is a compare-and-swap on the row, so concurrent changes
//! (two removals, a removal and a set-primary) never overwrite each other.

use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::column_families::CF_SIGN_IN_SETTINGS;
use zid_storage::Storage;

use super::AuthMethodsService;
use crate::credentials::{CredentialRef, SignInSettings};
use crate::errors::*;

/// Attempts at a contended compare-and-swap of the settings row.
const SETTINGS_UPDATE_ATTEMPTS: usize = 5;
/// How long a removal may hold its lease before others may proceed.
const REMOVAL_LEASE_SECS: u64 = 30;

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// The identity's settings; defaults when it has none.
    pub(super) async fn sign_in_settings(&self, identity_id: Uuid) -> Result<SignInSettings> {
        let settings: Option<SignInSettings> =
            self.storage.get(CF_SIGN_IN_SETTINGS, &identity_id).await?;
        Ok(settings.unwrap_or_default())
    }

    /// Apply `change` to the identity's settings row by compare-and-swap.
    /// An error from `change` aborts without writing.
    pub(super) async fn update_sign_in_settings(
        &self,
        identity_id: Uuid,
        change: impl Fn(&mut SignInSettings) -> Result<()>,
    ) -> Result<()> {
        for _ in 0..SETTINGS_UPDATE_ATTEMPTS {
            let current: Option<SignInSettings> =
                self.storage.get(CF_SIGN_IN_SETTINGS, &identity_id).await?;
            let mut next = current.clone().unwrap_or_default();
            change(&mut next)?;
            let stored = match &current {
                None => {
                    self.storage
                        .put_if_absent(CF_SIGN_IN_SETTINGS, &identity_id, &next)
                        .await?
                }
                Some(current) => {
                    self.storage
                        .compare_and_swap(CF_SIGN_IN_SETTINGS, &identity_id, current, &next)
                        .await?
                }
            };
            if stored {
                return Ok(());
            }
        }
        Err(AuthMethodsError::CredentialChangeInProgress)
    }

    /// Take the removal lease, failing while another removal holds it.
    pub(super) async fn acquire_removal_lease(&self, identity_id: Uuid) -> Result<()> {
        self.update_sign_in_settings(identity_id, |settings| {
            let now = current_timestamp();
            if settings
                .removal_lease_until
                .is_some_and(|until| until > now)
            {
                return Err(AuthMethodsError::CredentialChangeInProgress);
            }
            settings.removal_lease_until = Some(now.saturating_add(REMOVAL_LEASE_SECS));
            Ok(())
        })
        .await
    }

    /// Release the removal lease; forget `removed` if it was the primary.
    pub(super) async fn release_removal_lease(
        &self,
        identity_id: Uuid,
        removed: Option<&CredentialRef>,
    ) -> Result<()> {
        self.update_sign_in_settings(identity_id, |settings| {
            settings.removal_lease_until = None;
            if removed.is_some() && settings.primary.as_ref() == removed {
                settings.primary = None;
            }
            Ok(())
        })
        .await
    }
}
