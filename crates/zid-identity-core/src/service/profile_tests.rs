//! Profile reads and writes through the service on the in-memory backend.

use std::sync::Arc;

use uuid::Uuid;
use zid_policy::PolicyEngineImpl;
use zid_storage::testing::test_cipher;
use zid_storage::{EncryptedStorage, MemoryBackend};

use crate::errors::IdentityCoreError;
use crate::profile::{FieldUpdate, ImageType, ProfileError, ProfileUpdate, MAX_AVATAR_BYTES};
use crate::service::{test_support, IdentityCoreService};
use crate::traits::{mocks::MockEventPublisher, IdentityCore};

type Service =
    IdentityCoreService<PolicyEngineImpl<EncryptedStorage>, MockEventPublisher, EncryptedStorage>;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x01\0\0\0\x01";
const GIF: &[u8] = b"GIF89a\x01\0\x01\0\0\0\0;";

fn service() -> Service {
    let backend = Arc::new(MemoryBackend::new());
    let storage = Arc::new(EncryptedStorage::new(backend, test_cipher()));
    let policy = Arc::new(PolicyEngineImpl::new(Arc::clone(&storage)));
    IdentityCoreService::new(policy, Arc::new(MockEventPublisher), storage)
}

/// A service with one active identity.
async fn with_identity() -> (Service, Uuid) {
    let service = service();
    let request = test_support::create_identity_request();
    let identity = service.create_identity(request).await.unwrap();
    (service, identity.identity_id)
}

fn set(value: &str) -> FieldUpdate {
    FieldUpdate::Set(value.to_string())
}

#[tokio::test]
async fn new_identity_has_an_empty_profile() {
    let (service, id) = with_identity().await;
    let profile = service.get_profile(id).await.unwrap();
    assert_eq!(profile, Default::default());
}

#[tokio::test]
async fn text_fields_are_set_kept_and_cleared() {
    let (service, id) = with_identity().await;
    let first = ProfileUpdate {
        name: set(" Ada "),
        bio: set("Mathematician"),
        status: set("Computing"),
    };
    let updated = service.update_profile(id, first).await.unwrap();
    assert_eq!(updated.name.as_deref(), Some("Ada"));
    assert!(updated.updated_at > 0);
    assert_eq!(service.get_profile(id).await.unwrap(), updated);

    let second = ProfileUpdate {
        name: FieldUpdate::Keep,
        bio: FieldUpdate::Clear,
        status: set(""),
    };
    let updated = service.update_profile(id, second).await.unwrap();
    assert_eq!(updated.name.as_deref(), Some("Ada"));
    assert_eq!(updated.bio, None);
    assert_eq!(updated.status, None);
    assert_eq!(service.get_profile(id).await.unwrap(), updated);
}

#[tokio::test]
async fn invalid_update_writes_nothing() {
    let (service, id) = with_identity().await;
    let update = ProfileUpdate {
        name: set("fine"),
        status: set(&"s".repeat(101)),
        ..ProfileUpdate::default()
    };
    let error = service.update_profile(id, update).await.unwrap_err();
    assert!(matches!(
        error,
        IdentityCoreError::Profile(ProfileError::TooLong {
            field: "status",
            ..
        })
    ));
    assert_eq!(service.get_profile(id).await.unwrap(), Default::default());
}

#[tokio::test]
async fn avatar_is_stored_replaced_and_removed() {
    let (service, id) = with_identity().await;
    let first = service.set_avatar(id, PNG.to_vec()).await.unwrap();
    let first_ref = first.avatar.unwrap();
    assert_eq!(first_ref.image_type, ImageType::Png);
    assert_eq!(first_ref.byte_len as usize, PNG.len());
    let image = service.get_avatar_image(first_ref.avatar_id).await.unwrap();
    let image = image.unwrap();
    assert_eq!((image.identity_id, image.bytes.as_slice()), (id, PNG));

    let second = service.set_avatar(id, GIF.to_vec()).await.unwrap();
    let second_ref = second.avatar.unwrap();
    assert_ne!(second_ref.avatar_id, first_ref.avatar_id);
    assert_eq!(second_ref.image_type, ImageType::Gif);
    let old = service.get_avatar_image(first_ref.avatar_id).await.unwrap();
    assert!(old.is_none(), "replaced image is deleted");

    let removed = service.remove_avatar(id).await.unwrap();
    assert_eq!(removed.avatar, None);
    let gone = service
        .get_avatar_image(second_ref.avatar_id)
        .await
        .unwrap();
    assert!(gone.is_none(), "removed image is deleted");
    let again = service.remove_avatar(id).await.unwrap();
    assert_eq!(again, removed, "removing no avatar changes nothing");
}

#[tokio::test]
async fn avatar_keeps_text_fields() {
    let (service, id) = with_identity().await;
    let update = ProfileUpdate {
        name: set("Ada"),
        ..ProfileUpdate::default()
    };
    service.update_profile(id, update).await.unwrap();
    let profile = service.set_avatar(id, PNG.to_vec()).await.unwrap();
    assert_eq!(profile.name.as_deref(), Some("Ada"));
}

#[tokio::test]
async fn bad_avatars_are_refused() {
    let (service, id) = with_identity().await;
    let cases = [
        (b"<svg/>".to_vec(), ProfileError::UnsupportedImage),
        (Vec::new(), ProfileError::EmptyAvatar),
        (
            [PNG, &vec![0; MAX_AVATAR_BYTES]].concat(),
            ProfileError::AvatarTooLarge {
                max_bytes: MAX_AVATAR_BYTES,
            },
        ),
    ];
    for (bytes, expected) in cases {
        let error = service.set_avatar(id, bytes).await.unwrap_err();
        assert!(
            matches!(&error, IdentityCoreError::Profile(e) if *e == expected),
            "{error}"
        );
    }
    assert_eq!(service.get_profile(id).await.unwrap().avatar, None);
}

#[tokio::test]
async fn only_active_identities_write() {
    let (service, id) = with_identity().await;
    service.disable_identity(id).await.unwrap();
    let update = ProfileUpdate {
        name: set("Ada"),
        ..ProfileUpdate::default()
    };
    let error = service.update_profile(id, update).await.unwrap_err();
    assert!(matches!(error, IdentityCoreError::IdentityNotActive { .. }));
    let error = service.set_avatar(id, PNG.to_vec()).await.unwrap_err();
    assert!(matches!(error, IdentityCoreError::IdentityNotActive { .. }));

    let unknown = Uuid::new_v4();
    let error = service.set_avatar(unknown, PNG.to_vec()).await.unwrap_err();
    assert!(matches!(error, IdentityCoreError::NotFound(i) if i == unknown));
}
