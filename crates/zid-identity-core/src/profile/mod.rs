//! Profile of an identity: display name, bio, status line and avatar.
//!
//! Only the owner edits a profile. Text fields are validated here
//! ([`ProfileUpdate::validated`]) and avatars are checked by their bytes
//! ([`validate_avatar`]), so every caller of the service gets the same rules.
//!
//! Stored layout (bincode, field order is the layout; append new fields
//! only through a new record type):
//! - `profiles`: `identity_id -> Profile`
//! - `profile_avatars`: `avatar_id -> AvatarImage`

mod image;
mod text;

pub use image::{validate_avatar, ImageType, MAX_AVATAR_BYTES};
pub use text::{
    FieldUpdate, ProfileUpdate, MAX_PROFILE_BIO_CHARS, MAX_PROFILE_NAME_CHARS,
    MAX_PROFILE_STATUS_CHARS,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// The profile of one identity. A missing row reads as `Profile::default()`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// Display name
    pub name: Option<String>,
    /// Short free text about the person
    pub bio: Option<String>,
    /// Custom status line (not presence)
    pub status: Option<String>,
    /// The current avatar, if one was uploaded
    pub avatar: Option<AvatarRef>,
    /// Unix seconds of the last change; 0 for a profile never edited
    pub updated_at: u64,
}

/// Pointer from a profile to its stored avatar image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvatarRef {
    /// Key of the image in `profile_avatars`; random and new per upload, so
    /// the image under one id never changes
    pub avatar_id: Uuid,
    /// Type sniffed from the bytes at upload
    pub image_type: ImageType,
    /// Size of the image in bytes
    pub byte_len: u32,
    /// Unix seconds of the upload
    pub uploaded_at: u64,
}

/// An uploaded avatar image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvatarImage {
    /// Identity whose avatar this is
    pub identity_id: Uuid,
    /// Type sniffed from the bytes at upload
    pub image_type: ImageType,
    /// The image file as uploaded
    pub bytes: Vec<u8>,
}

/// Why a profile change was refused. Messages name the field and limit and
/// never quote the input, so they are safe to show to the client.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProfileError {
    /// A text field is over its character limit
    #[error("{field} is too long (max {max} characters)")]
    TooLong { field: &'static str, max: usize },

    /// A text field holds control characters it does not allow
    #[error("{field} must not contain control characters")]
    ControlCharacters { field: &'static str },

    /// The avatar upload had no bytes
    #[error("The avatar image is empty")]
    EmptyAvatar,

    /// The avatar is larger than [`MAX_AVATAR_BYTES`]
    #[error("The avatar image is too large (max {max_bytes} bytes)")]
    AvatarTooLarge { max_bytes: usize },

    /// The avatar bytes are not a PNG, JPEG, WebP or GIF image
    #[error("The avatar must be a PNG, JPEG, WebP or GIF image")]
    UnsupportedImage,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stored layout is bincode in field order; this pins it so a
    /// reordered or inserted field fails here instead of misreading rows.
    #[test]
    fn profile_layout_is_pinned() {
        let avatar_id = Uuid::from_u128(0x0102);
        let profile = Profile {
            name: Some("A".into()),
            bio: None,
            status: Some("S".into()),
            avatar: Some(AvatarRef {
                avatar_id,
                image_type: ImageType::Png,
                byte_len: 7,
                uploaded_at: 9,
            }),
            updated_at: 11,
        };
        let mut expected = vec![1u8, 1, 0, 0, 0, 0, 0, 0, 0, b'A', 0, 1];
        expected.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0, b'S', 1]);
        expected.extend_from_slice(&[16, 0, 0, 0, 0, 0, 0, 0]);
        expected.extend_from_slice(avatar_id.as_bytes());
        expected.extend_from_slice(&[0, 0, 0, 0, 7, 0, 0, 0]);
        expected.extend_from_slice(&[9, 0, 0, 0, 0, 0, 0, 0, 11, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(bincode::serialize(&profile).unwrap(), expected);
        let back: Profile = bincode::deserialize(&expected).unwrap();
        assert_eq!(back, profile);
    }

    #[test]
    fn avatar_image_round_trips() {
        let image = AvatarImage {
            identity_id: Uuid::new_v4(),
            image_type: ImageType::Gif,
            bytes: b"GIF89a....".to_vec(),
        };
        let bytes = bincode::serialize(&image).unwrap();
        assert_eq!(bincode::deserialize::<AvatarImage>(&bytes).unwrap(), image);
    }

    #[test]
    fn errors_never_quote_input() {
        let error = ProfileError::TooLong {
            field: "name",
            max: 64,
        };
        assert_eq!(error.to_string(), "name is too long (max 64 characters)");
    }
}
