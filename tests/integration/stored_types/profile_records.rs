//! Profile records: the profile row and uploaded avatar images.

use uuid::Uuid;
use zid_identity_core::{AvatarImage, AvatarRef, ImageType, Profile};
use zid_storage::{CF_PROFILES, CF_PROFILE_AVATARS};

use super::harness::{Db, Write};

const DISPLAY_NAME: &str = "Profile Display Name";
const IMAGE: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR avatar pixels";

/// Profile edits write `identity_id -> Profile` by compare-and-swap; the
/// name must only appear sealed.
#[tokio::test]
async fn profile_records() {
    let db = Db::new().await;
    let identity_id = Uuid::new_v4();
    let profile = Profile {
        name: Some(DISPLAY_NAME.to_string()),
        bio: Some("Bio line one\nline two".to_string()),
        status: Some("Out to lunch".to_string()),
        avatar: Some(AvatarRef {
            avatar_id: Uuid::new_v4(),
            image_type: ImageType::WebP,
            byte_len: 1024,
            uploaded_at: 1_700_000_060,
        }),
        updated_at: 1_700_000_070,
    };
    let marker = DISPLAY_NAME.as_bytes();
    db.round_trip(
        CF_PROFILES,
        &identity_id,
        &profile,
        Write::SwapFromAbsent,
        marker,
    )
    .await;
}

/// An upload writes `avatar_id -> AvatarImage` with `put`; the image bytes
/// must only appear sealed.
#[tokio::test]
async fn avatar_image_records() {
    let db = Db::new().await;
    let image = AvatarImage {
        identity_id: Uuid::new_v4(),
        image_type: ImageType::Png,
        bytes: IMAGE.to_vec(),
    };
    let avatar_id = Uuid::new_v4();
    db.round_trip(CF_PROFILE_AVATARS, &avatar_id, &image, Write::Put, IMAGE)
        .await;
}
