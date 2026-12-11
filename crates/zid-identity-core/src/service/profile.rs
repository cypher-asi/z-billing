//! Profiles: the owner-edited name, bio, status and avatar of an identity.
//!
//! Decision (revisit if avatar traffic or size grows): avatar images are
//! kept in zauth's own encrypted storage (`profile_avatars`, Postgres on the
//! hosted deployment, RocksDB or memory elsewhere) and served by zauth at
//! `GET /v1/avatars/:avatar_id`, rather than in an external object store
//! such as S3 or Vercel Blob, which would need new credentials. Profiles
//! only hold an [`AvatarRef`], so images can move to another store later
//! without changing what a profile row means.
//!
//! Invariants:
//! - A profile row only changes by compare-and-swap from the value just
//!   read. A lost race re-reads and re-applies the same change, up to
//!   [`PROFILE_WRITE_ATTEMPTS`] times, then fails with `ConcurrentUpdate`;
//!   concurrent edits of different fields both land.
//! - An avatar id is random and written once, so the image under it never
//!   changes. A replaced or removed image row is deleted once the profile
//!   no longer points at it; an upload whose profile swap fails deletes its
//!   own image.
//! - Writes need an active identity; reads do not.
//!
//! Failure modes: a crash between storing an image and swapping the profile
//! leaves an image row no profile points at and whose id was never handed
//! out. A failed delete of a replaced image is logged and leaves that image
//! readable at its old link; nothing points at it any more.

use uuid::Uuid;
use zid_policy::PolicyEngine;
use zid_storage::{Storage, CF_PROFILES, CF_PROFILE_AVATARS};

use super::IdentityCoreService;
use crate::errors::{IdentityCoreError, Result};
use crate::profile::{validate_avatar, AvatarImage, AvatarRef, Profile, ProfileUpdate};
use crate::traits::EventPublisher;
use crate::types::{current_timestamp, IdentityStatus};

/// How many times a profile write re-reads after losing a race.
const PROFILE_WRITE_ATTEMPTS: usize = 3;

impl<P, E, S> IdentityCoreService<P, E, S>
where
    P: PolicyEngine + 'static,
    E: EventPublisher + 'static,
    S: Storage + 'static,
{
    /// The profile of `identity_id`; empty if it was never edited.
    pub async fn get_profile(&self, identity_id: Uuid) -> Result<Profile> {
        let stored: Option<Profile> = self.storage.get(CF_PROFILES, &identity_id).await?;
        Ok(stored.unwrap_or_default())
    }

    /// Change the text fields of `identity_id`'s profile; see
    /// [`ProfileUpdate::validated`] for the rules. An update that changes
    /// nothing writes nothing.
    pub async fn update_profile(
        &self,
        identity_id: Uuid,
        update: ProfileUpdate,
    ) -> Result<Profile> {
        let update = update.validated()?;
        if update.is_noop() {
            return self.get_profile(identity_id).await;
        }
        self.ensure_active(identity_id).await?;
        let (_, updated) = self
            .modify_profile(identity_id, |profile| update.apply(profile))
            .await?;
        Ok(updated)
    }

    /// Store `bytes` as the new avatar of `identity_id`, replacing (and
    /// deleting) any previous one. The type comes from the bytes.
    pub async fn set_avatar(&self, identity_id: Uuid, bytes: Vec<u8>) -> Result<Profile> {
        let image_type = validate_avatar(&bytes)?;
        self.ensure_active(identity_id).await?;
        let avatar = AvatarRef {
            avatar_id: Uuid::new_v4(),
            image_type,
            byte_len: u32::try_from(bytes.len())
                .map_err(|_| IdentityCoreError::Other("Avatar size overflow".into()))?,
            uploaded_at: current_timestamp(),
        };
        let image = AvatarImage {
            identity_id,
            image_type,
            bytes,
        };
        self.storage
            .put(CF_PROFILE_AVATARS, &avatar.avatar_id, &image)
            .await?;
        match self
            .modify_profile(identity_id, |profile| profile.avatar = Some(avatar))
            .await
        {
            Ok((previous, updated)) => {
                self.delete_avatar_image(previous.avatar).await;
                tracing::info!(%identity_id, avatar_id = %avatar.avatar_id, byte_len = avatar.byte_len, "Avatar set");
                Ok(updated)
            }
            Err(error) => {
                self.delete_avatar_image(Some(avatar)).await;
                Err(error)
            }
        }
    }

    /// Remove the avatar of `identity_id`, deleting its image. Without an
    /// avatar this writes nothing and returns the profile as it is.
    pub async fn remove_avatar(&self, identity_id: Uuid) -> Result<Profile> {
        let current = self.get_profile(identity_id).await?;
        if current.avatar.is_none() {
            return Ok(current);
        }
        self.ensure_active(identity_id).await?;
        let (previous, updated) = self
            .modify_profile(identity_id, |profile| profile.avatar = None)
            .await?;
        self.delete_avatar_image(previous.avatar).await;
        tracing::info!(%identity_id, "Avatar removed");
        Ok(updated)
    }

    /// The avatar image stored under `avatar_id`, if any.
    pub async fn get_avatar_image(&self, avatar_id: Uuid) -> Result<Option<AvatarImage>> {
        Ok(self.storage.get(CF_PROFILE_AVATARS, &avatar_id).await?)
    }

    /// Fail unless `identity_id` exists and is active.
    async fn ensure_active(&self, identity_id: Uuid) -> Result<()> {
        let identity = self.get_identity_internal(identity_id).await?;
        match identity.status {
            IdentityStatus::Active => Ok(()),
            IdentityStatus::Frozen => Err(IdentityCoreError::IdentityFrozen(identity_id)),
            status => Err(IdentityCoreError::IdentityNotActive {
                status,
                reason: "Only active identities can edit their profile".to_string(),
            }),
        }
    }

    /// Apply `change` to the stored profile by compare-and-swap, retrying
    /// lost races. Returns the profile before and after the change.
    async fn modify_profile<F>(&self, identity_id: Uuid, change: F) -> Result<(Profile, Profile)>
    where
        F: Fn(&mut Profile) + Send + Sync,
    {
        for _ in 0..PROFILE_WRITE_ATTEMPTS {
            let current: Option<Profile> = self.storage.get(CF_PROFILES, &identity_id).await?;
            let mut updated = current.clone().unwrap_or_default();
            change(&mut updated);
            updated.updated_at = current_timestamp();
            if self
                .storage
                .compare_and_swap_entry(CF_PROFILES, &identity_id, current.as_ref(), Some(&updated))
                .await?
            {
                return Ok((current.unwrap_or_default(), updated));
            }
        }
        Err(IdentityCoreError::ConcurrentUpdate {
            what: "profile",
            id: identity_id,
        })
    }

    /// Delete the image of `avatar`, if any. Best effort: a failure is
    /// logged, since the profile no longer points at the image.
    async fn delete_avatar_image(&self, avatar: Option<AvatarRef>) {
        let Some(avatar) = avatar else {
            return;
        };
        let avatar_id = avatar.avatar_id;
        if let Err(error) = self.storage.delete(CF_PROFILE_AVATARS, &avatar_id).await {
            tracing::warn!(%avatar_id, %error, "Failed to delete an unreferenced avatar image");
        }
    }
}
